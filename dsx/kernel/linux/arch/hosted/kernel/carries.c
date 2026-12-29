// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A processor whose idle task runs in a program's compartment (asm/carries.h).
 *
 * To wake a task that sleeps takes the host two switches of threads otherwise: to the thread that is the task's
 * processor, and from there to the program's own thread. Here the program's thread sleeps in the processor's
 * place, so there is one.
 *
 * While it waits all of the idle task's registers are in the kernel's memory, as of any code that left its
 * compartment (hosted_direct_out()). So the processor's own thread goes on with it whenever it is woken: for a
 * timer, for a task that is not the thread's, when the program's process is stopped or gone. It is woken for
 * all but the one wake that is for the thread itself, so no program keeps a processor from the others.
 *
 * The task's kernel stack is the processor's own thread's as well for as long as that waits for the program's:
 * it stands in hosted_guest() at the stack's end. So the task cannot go on elsewhere until that thread went to
 * the idle task's stack. `carried` in thread_struct says until when, and whoever switches to the task waits
 * for it (hosted_carried_home()). Who is waited for takes no lock on that way.
 *
 * The thread runs other tasks of its program in the same way (hosted_switching). What a program's code has of the
 * processor goes with its task then: the extended state and the bases of FS and GS, which are on the task's stack
 * and in its thread_struct while it sleeps. The kernel's stack of whoever runs is in the thread's slot. All else
 * that the host knows of a thread is about the thread, whoever runs on it: its channel, its place, its breakpoints,
 * and where it says that it is in the kernel's code. That is the door of the task whose stack the processor's own
 * thread stands on, the carrier's, which therefore stays until that thread has left.
 *
 * As a task leaves the compartment on another's thread, the two trade their threads: the one that runs is the
 * task's from then on. Nobody is woken for it.
 */

#include <linux/atomic.h>
#include <linux/bug.h>
#include <linux/cpumask.h>
#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/irqflags.h>
#include <linux/panic.h>
#include <linux/percpu.h>
#include <linux/pid.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/sched/clock.h>
#include <linux/sched/debug.h>
#include <linux/sched/task.h>
#include <linux/sched/task_stack.h>
#include <linux/smp.h>
#include <linux/string.h>
#include <linux/swap.h>
#include <linux/thread_info.h>
#include <linux/wait.h>

#include <asm/carries.h>
#include <asm/cpu_x86_64.h>
#include <asm/direct.h>
#include <asm/door.h>
#include <asm/host.h>
#include <asm/inside.h>
#include <asm/own.h>
#include <asm/processor.h>
#include <asm/shown.h>
#include <asm/stack.h>
#include <asm/switch_to.h>

#include "../../../kernel/sched/sched.h"

#ifdef HOSTED_CARRIES

/* The task whose thread carries the processor, and whose program's state that thread's processor has. */
static DEFINE_PER_CPU(struct task_struct *, carrier);
static DEFINE_PER_CPU(struct task_struct *, owner);

/* What came of it, for a kernel that is made to be measured. */
enum { WAITED, SWITCHED, STAYED, TRADED, BROUGHT, COUNTS };
#ifdef CONFIG_HOSTED_TEST_SPENT
static DEFINE_PER_CPU(unsigned long, counted[COUNTS]);
#define COUNT(what)	raw_cpu_inc(counted[what])

void hosted_carries_say(void)
{
	unsigned long all[COUNTS] = {};
	unsigned int cpu, what;

	for_each_possible_cpu(cpu)
		for (what = 0; what < COUNTS; what++)
			all[what] += READ_ONCE(per_cpu(counted[what], cpu));
	pr_info("hosted_carries: %lu waits in a processor's place, %lu switches to another task there, for %lu wakes that stayed, %lu threads traded, %lu states brought\n",
		all[WAITED], all[SWITCHED], all[STAYED], all[TRADED], all[BROUGHT]);
}
#else
#define COUNT(what)	do { } while (0)
#endif

/* kernel/inside_x86_64.S */
asmlinkage void hosted_take_over_idle(struct pt_regs *record, struct hosted_door *door, unsigned long irqs_on,
				      struct task_struct *task);
asmlinkage void hosted_takes_back(struct hosted_door *door, unsigned long back, struct task_struct *task);
asmlinkage bool hosted_call_below(bool (*work)(void), unsigned long sp);

static unsigned long *sleeps_of(unsigned int cpu)
{
	return &hosted_host->timer_asks[HOSTED_ASKS_SLEEPS(hosted_host->processors) + cpu];
}

struct task_struct *hosted_carrier(unsigned int cpu)
{
	return READ_ONCE(per_cpu(carrier, cpu));
}

struct hosted_door *hosted_door_here(void)
{
	struct task_struct *task = this_cpu_read(carrier);

	return task && hosted_is_inside() ? &task->thread.door : &current->thread.door;
}

static __always_inline unsigned long *end_of(struct task_struct *task)
{
	return (unsigned long *)(task_stack_page(task) + THREAD_SIZE);
}

/*
 * The extended state of a program, on the kernel stack of its task in the form that has only the parts it uses
 * (XSAVEC).
 *
 * It is between where the task's calls begin (hosted_door_open()) and the frames of hosted_guest() above, which
 * are a few hundred bytes: a place that every such stack has, and has memory for. It is written there while
 * the task sleeps in a call. No other task's state fits where a program uses AVX-512, and such a task goes on
 * as one that is not kept.
 */
#define STATE_PARTS	10
#define STATE_LEAF	0xd
#define STATE_LEGACY	512
#define STATE_HEADER	64
#define STATE_COMPACT	BIT_ULL(63)
#define STATE_FIRST	3UL

bool hosted_switching __ro_after_init;
static struct {
	unsigned int length, begins;
	bool aligned;
} parts[STATE_PARTS] __ro_after_init;

static u64 *state_of(struct task_struct *task)
{
	return (u64 *)ALIGN((unsigned long)end_of(task) - HOSTED_DOOR_STACK, 64);
}

/* How long the state with the parts of `has` is there. */
static unsigned int state_length(unsigned long has)
{
	unsigned int length = STATE_LEGACY + STATE_HEADER, part;

	for (part = 2; part < STATE_PARTS; part++) {
		if (!(has & BIT(part)))
			continue;
		if (parts[part].aligned)
			length = ALIGN(length, 64);
		length += parts[part].length;
	}
	return length;
}

static int __init switching_begins(void)
{
	unsigned int part;
	u32 out[4];

	if (!hosted_host->carries || !hosted_host->switches || hosted_highest(STATE_LEAF) < STATE_LEAF)
		return 0;
	/* XSAVEC, and XGETBV that says which parts are used. */
	hosted_cpuid(STATE_LEAF, 1, out);
	if ((out[HOSTED_EAX] & 6) != 6)
		return 0;
	for (part = 2; part < STATE_PARTS; part++) {
		hosted_cpuid(STATE_LEAF, part, out);
		parts[part].length = out[HOSTED_EAX];
		parts[part].begins = out[HOSTED_EBX];
		parts[part].aligned = out[HOSTED_ECX] & 2;
	}
	hosted_switching = true;
	pr_info("hosted: tasks of a program are switched in its compartment\n");
	return 0;
}
core_initcall(switching_begins);

/* Which parts of the state the program that ran last uses, in a compartment. */
static __always_inline unsigned long parts_used(void)
{
	u32 low, high;

	asm volatile("xgetbv" : "=a" (low), "=d" (high) : "c" (1));
	return low | (unsigned long)high << 32;
}

/* The current task is about to sleep in its compartment: what its program has of the processor is kept. */
static __always_inline void keeps(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;
	u64 *state = state_of(task);
	unsigned long has;

	/* The processor has another's: this one's is there since it slept last. */
	if (this_cpu_read(carrier) && this_cpu_read(owner) != task)
		return;
	WRITE_ONCE(thread->kept, false);
	has = parts_used() | STATE_FIRST;
	if ((has >> STATE_PARTS) || state_length(has) > HOSTED_STATE_ROOM - 64)
		return;
	/* The processor does not write all of the header, and refuses one with anything else in it. */
	memset(state + STATE_LEGACY / sizeof(*state), 0, STATE_HEADER);
	if (hosted_direct_keep(state, has, &thread->fsbase))
		WRITE_ONCE(thread->kept, true);
}

/* Whether the processor may go on with `to` on the thread that carries it for `task`, in the compartment. */
static __always_inline bool stands_in(struct task_struct *task, struct task_struct *to)
{
	struct thread_struct *thread = &to->thread;

	/* What `task` had of the processor is written over then, as is that of any other before. */
	return hosted_switching && task->thread.kept && to->mm && to->mm == task->mm && thread->kept &&
	       thread->door.taken &&
	       !READ_ONCE(thread->carried) && thread->guest && !to->ptrace && !thread->sleeps_for &&
	       READ_ONCE(task->thread.carried) != HOSTED_CARRIED_WANTED &&
	       !test_tsk_thread_flag(to, TIF_SYSCALL_TRACE) && !test_tsk_thread_flag(to, TIF_SINGLESTEP);
}

/* The thread of `task` carries this processor no more. The task may be another processor's from here on. */
static __always_inline void ends(struct task_struct *task)
{
	this_cpu_write(carrier, NULL);
	if (xchg(&task->thread.carried, HOSTED_CARRIED_NOT) == HOSTED_CARRIED_WANTED)
		hosted_host->lock_kick(&task->thread.carried, ~0UL);
}

/* How long after a wake a task may be preempted and still be one that was about to sleep. */
#define ABOUT_TO_SLEEP	(100 * NSEC_PER_USEC)
#define DOUBTS		16

/*
 * It is in the scheduler's section as __switch_to() is, whose caller has the lock of the run queue, and so are
 * those below that it calls.
 */
__sched bool hosted_switches_inside(struct task_struct *from, struct task_struct *to)
{
	struct thread_struct *thread = &from->thread;
	struct task_struct *task;

	if (!hosted_host->carries || !hosted_is_inside())
		return false;
	task = this_cpu_read(carrier);
	if (is_idle_task(from))
		return task && (task == to || stands_in(task, to));
	if (thread->stayed) {
		/* It said that it was about to sleep, and ran on. */
		if (!READ_ONCE(from->__state) && local_clock() - thread->stayed > ABOUT_TO_SLEEP)
			thread->doubted = DOUBTS;
		thread->stayed = 0;
	}
	/*
	 * One that ends, one that waits for a lock of tasks, whose holder the host is asked to run, and one that is
	 * watched have more to do in the kernel's process.
	 */
	if (!from->mm || (READ_ONCE(from->__state) & TASK_DEAD) || from->ptrace ||
	    test_tsk_thread_flag(from, TIF_SYSCALL_TRACE) || test_tsk_thread_flag(from, TIF_SINGLESTEP))
		return false;
	/* Also for one that leaves now: another thread may go on with it later. */
	if (hosted_switching)
		keeps(from);
	if (thread->sleeps_for)
		return false;
	if (!is_idle_task(to) && to != task && !stands_in(task ?: from, to))
		return false;
	if (task) {
		/* One that ran on another's thread. Its own has what it had when it left that. */
		if (from != task) {
			/* It leaves with what is nowhere else than in the processor. */
			if (!thread->kept)
				return false;
			if (READ_ONCE(task->thread.carried) == HOSTED_CARRIED_WANTED && to != task)
				return false;
			thread->stale = true;
			WRITE_ONCE(thread->door.taken, 1);
		}
		return hosted_is_inside();
	}
	thread->carried_on = hosted_this_cpu;
	this_cpu_write(owner, from);
	this_cpu_write(carrier, from);
	/* Before the task can be woken: the lock of the run queue is let go of behind the switch. */
	WRITE_ONCE(thread->carried, HOSTED_CARRIED);
	if (hosted_is_inside())
		return true;
	/* One of the touches above was not in the compartment. */
	ends(from);
	return false;
}

/* The current task goes on in the compartment, on the thread that carries the processor. */
static __sched void goes_on(struct task_struct *task)
{
	struct thread_struct *thread = &current->thread;
	unsigned long stack = (unsigned long)end_of(current) - HOSTED_DOOR_STACK;

	if (current != task) {
		/* Where its registers are, and that nobody has taken the call over. */
		WRITE_ONCE(thread->door.taken, 0);
		thread->whole = false;
		thread->changed = false;
	}
	if (this_cpu_read(owner) != current) {
		COUNT(SWITCHED);
		/* Neither has it until all is there. */
		this_cpu_write(owner, NULL);
		if (hosted_direct_give(state_of(current), &thread->fsbase))
			this_cpu_write(owner, current);
	}
	/* Its next call begins on its own stack. */
	hosted_direct_stack(stack);
	if (hosted_is_inside()) {
		/* Its program goes on from here, and changes what is kept. */
		WRITE_ONCE(thread->kept, false);
		if (current == task)
			ends(task);
	} else if (current != task) {
		/* It left in between, and some of the first may have been written after that. */
		WRITE_ONCE(thread->door.taken, 1);
		thread->whole = true;
		thread->changed = true;
	}
}

bool hosted_wanted_back(void)
{
	struct task_struct *task = this_cpu_read(carrier);

	return task && task != current && READ_ONCE(task->thread.carried) == HOSTED_CARRIED_WANTED;
}

void hosted_has_turn(bool has)
{
	struct task_struct *task;

	WRITE_ONCE(current->thread.door.turn, has);
	/* The host looks at the door of whose thread it is. */
	if (hosted_is_inside()) {
		task = this_cpu_read(carrier);
		if (task && task != current)
			WRITE_ONCE(task->thread.door.turn, has);
	}
}

__sched void hosted_switched(void)
{
	struct task_struct *task;

	/* What left the compartment meanwhile has ended this already. */
	if (likely(!hosted_is_inside()))
		return;
	task = this_cpu_read(carrier);
	if (!is_idle_task(current)) {
		if (task)
			goes_on(task);
		return;
	}
	/*
	 * Whoever takes mappings of the kernel's away looks for the carrier after it said so, and does not
	 * wait for a processor without one (mm/shown.c). The barrier is that of the lock in between.
	 */
	smp_mb();
	hosted_shown_visit();
}

/*
 * The processor's own thread is asked, and not the program's, which may never run again. It finds the idle task's
 * registers in the kernel's memory while the program's thread waits. While that one runs the idle task or another
 * one, it looks for this before it waits again or goes back to a program.
 */
__sched void hosted_carried_home(struct task_struct *task)
{
	u32 *word = &task->thread.carried;

	for (;;) {
		/* All that the other processor's thread wrote of the task is seen behind this. */
		u32 seen = smp_load_acquire(word);

		if (!seen)
			return;
		if (seen == HOSTED_CARRIED) {
			if (cmpxchg(word, HOSTED_CARRIED, HOSTED_CARRIED_WANTED) != HOSTED_CARRIED)
				continue;
			hosted_host->interrupt_send(READ_ONCE(task->thread.carried_on), HOSTED_IRQ_RESCHEDULE);
		}
		hosted_host->lock_wait(word, HOSTED_CARRIED_WANTED, 0, 0);
	}
}

/* Whether another processor has something to run. The last one that has not is to tell the host. */
static bool others_work(unsigned int cpu)
{
	unsigned int other;

	for_each_online_cpu(other)
		if (other != cpu && !READ_ONCE(*sleeps_of(other)))
			return true;
	return false;
}

bool hosted_idles_inside(void)
{
	unsigned int cpu = hosted_this_cpu;
	struct task_struct *task = this_cpu_read(carrier);
	unsigned long *sleeps;
	struct hosted_door *door;

	if (!task || !hosted_is_inside())
		return false;
	door = &task->thread.door;
	sleeps = sleeps_of(cpu);
	/*
	 * Said before the interrupts are looked for a last time. Who sends one writes it first and then reads this:
	 * one of the two sees the other. So with two that go to sleep at once, and look for the other's.
	 */
	xchg(sleeps, HOSTED_SLEEPS_CARRIED);
	if (READ_ONCE(hosted_irq_pending[cpu]))
		goto over;
	if (READ_ONCE(task->thread.carried) != HOSTED_CARRIED || !others_work(cpu)) {
		WRITE_ONCE(*sleeps, 0);
		hosted_go_outside();
		return false;
	}
	COUNT(WAITED);
	/* The host reads it as the thread leaves, and takes it away. */
	WRITE_ONCE(door->clock, HOSTED_DOOR_WAITS + hosted_host->processors + cpu);
	/* It returns here as the thread is woken, or in the kernel's process for anything else. */
	hosted_direct_waits(door->words);
	barrier();
	/*
	 * Only here is the task sure to be there still. Whoever took mappings away since then did not wait for this
	 * thread, and the host may not have had the door to read the word above: what the thread leaves for next is
	 * no wait. In the kernel's process hosted_carried_own() saw to that.
	 */
	if (hosted_is_inside()) {
		WRITE_ONCE(door->clock, 0);
		hosted_shown_visit();
	}
over:
	/* The interrupts are taken as the idle task turns them on, which reads the word after this. */
	xchg(sleeps, 0);
	return true;
}

bool hosted_wakes_carrier(unsigned int cpu)
{
	struct task_struct *task = hosted_carrier(cpu);
	unsigned int state;

	if (!task || READ_ONCE(*sleeps_of(cpu)) != HOSTED_SLEEPS_CARRIED)
		return false;
	state = READ_ONCE(task->__state);
	/* Another task's wake is the processor's own thread's: it would be there after one switch as well. */
	if (state != TASK_WAKING && state != TASK_RUNNING)
		return false;
	return cmpxchg(sleeps_of(cpu), HOSTED_SLEEPS_CARRIED, HOSTED_SLEEPS_WOKEN) == HOSTED_SLEEPS_CARRIED;
}

/* Called from hosted_take_over_idle() and hosted_takes_back(), off the stack of `task`. */
asmlinkage __visible void hosted_carried_over(struct task_struct *task)
{
	hosted_pages_behind();
	ends(task);
}

/* The registers of `task` are the kernel's: it slept in the middle of its call. */
static void slept(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;

	thread->whole = true;
	thread->changed = true;
	WRITE_ONCE(thread->wanted, false);
	/* The thread's processor has the state of whoever ran on it last. */
	thread->stale = this_cpu_read(owner) != task;
	WRITE_ONCE(thread->door.taken, 1);
}

/*
 * `other` ran on the thread of `task` and leaves the compartment there: that thread is its own from here on, and
 * `task` has the one that `other` had, which waits for the kernel. The host's part of it is with whom it finds the
 * threads, and which door is whose.
 */
static void trades(struct task_struct *task, struct task_struct *other)
{
	struct thread_struct *one = &task->thread, *two = &other->thread;
	unsigned int at;

	/* This is on the stack of `task`, above what is kept of its program. */
	if (hosted_stack_pointer < (unsigned long)end_of(task) - HOSTED_DOOR_STACK + HOSTED_STATE_ROOM + 192)
		panic("hosted: the frames above what is kept of a program are too long: %lu bytes\n",
		      (unsigned long)end_of(task) - hosted_stack_pointer);
	COUNT(TRADED);
	swap(one->guest, two->guest);
	for (at = 0; at < ARRAY_SIZE(one->debug_given); at++)
		swap(one->debug_given[at], two->debug_given[at]);
	swap(one->door.forgot, two->door.forgot);
	two->door.clock = 0;
	/* What it says of the lock of the queue is about `other`, whose own says so too. */
	WRITE_ONCE(one->door.turn, 0);
	WRITE_ONCE(two->door.state, READ_ONCE(one->door.state));
	hosted_host->guest_trade(one->guest, (unsigned long)&one->door,
				 (unsigned long)end_of(task) - HOSTED_DOOR_STACK,
				 two->guest, (unsigned long)&two->door,
				 (unsigned long)end_of(other) - HOSTED_DOOR_STACK);
	two->stale = this_cpu_read(owner) != other;
}

bool hosted_carried_own(unsigned long ip, unsigned long sp)
{
	struct task_struct *task = current, *other;
	struct thread_struct *thread = &task->thread;
	struct hosted_door *door = &thread->door;
	unsigned long *end, irqs_on, bottom;
	struct pt_regs *record;

	end = end_of(task);
	if (sp < (unsigned long)end && sp >= (unsigned long)task_stack_page(task)) {
		/* It was not yet, or no more, whose state the processor has. */
		if (this_cpu_read(owner) != task) {
			thread->stale = true;
			door->words[HOSTED_DOOR_FSBASE] = thread->fsbase;
			door->words[HOSTED_DOOR_GSBASE] = thread->gsbase;
		}
		ends(task);
		return true;
	}
	/* The end of any kernel stack names its task (asm/stack.h). */
	end = (unsigned long *)((((sp - hosted_memory_base) | (THREAD_SIZE - 1)) + hosted_memory_base) + 1);
	bottom = (unsigned long)end - THREAD_SIZE;
	other = NULL;
	if (bottom >= hosted_memory_base && bottom - hosted_memory_base < hosted_host->memory_size)
		other = (struct task_struct *)end[-HOSTED_STACK_TASK];
	/* The processor has nothing else to go on with. */
	if (!other || (unsigned long *)(task_stack_page(other) + THREAD_SIZE) != end ||
	    (other != idle_task(hosted_this_cpu) && other->mm != task->mm) ||
	    sp > (unsigned long)(end - HOSTED_STACK_WORDS) || sp < bottom + 1024 || !IS_ALIGNED(sp, sizeof(long)))
		panic("hosted: the thread of %s[%d] left as processor %lu at %lx, with its stack at %lx, which is nobody's that it runs\n",
		      task->comm, task_pid_nr(task), hosted_this_cpu, ip, sp);
	irqs_on = READ_ONCE(end[-HOSTED_STACK_IRQS_ON]);
	WRITE_ONCE(end[-HOSTED_STACK_IRQS_ON], 0);

	WRITE_ONCE(door->clock, 0);
	if (this_cpu_read(owner) == task)
		hosted_door_rest(thread, door->words);
	slept(task);
	record = hosted_door_record(door->words, ip, sp);
	if (!is_idle_task(other)) {
		if (this_cpu_read(owner) == other)
			hosted_door_rest(&other->thread, door->words);
		slept(other);
		trades(task, other);
		/* What it had is with the other thread now, and that one never had this task's. */
		thread->stale = true;
	}
	hosted_take_over_idle(record, door, irqs_on, task);
	WRITE_ONCE(door->taken, 0);
	WRITE_ONCE(door->state, HOSTED_DOOR_USER);
	return false;
}

/* What a thread left its program for, for the task whose thread it is since, on the same processor. */
static DEFINE_PER_CPU(struct hosted_left, lent_left);

void hosted_lent_leaves(const struct hosted_left *left)
{
	struct task_struct *task = current, *other = this_cpu_read(hosted_runs);
	struct hosted_door *door = &task->thread.door;

	if (other == task || is_idle_task(other))
		panic("hosted: the thread of %s[%d] left processor %lu for %lu, and nobody ran on it\n",
		      task->comm, task_pid_nr(task), hosted_this_cpu, left->reason);
	*this_cpu_ptr(&lent_left) = *left;
	slept(task);
	trades(task, other);
	task->thread.stale = true;
	/* As the thread was in its program its registers are asked of it, as after any leave. */
	hosted_takes_back(door, other->thread.door.back, task);
	WRITE_ONCE(door->taken, 0);
	WRITE_ONCE(door->state, HOSTED_DOOR_USER);
}

bool hosted_lent_left(struct hosted_left *left)
{
	struct hosted_left *here = this_cpu_ptr(&lent_left);

	if (likely(!here->reason))
		return false;
	*left = *here;
	here->reason = 0;
	return true;
}

bool hosted_state_home(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;
	const u8 *state = (const u8 *)state_of(task);
	unsigned int at = STATE_LEGACY + STATE_HEADER, length = at, part;
	unsigned long area, has;
	bool taken;

	if (likely(!thread->stale))
		return true;
	area = __get_free_pages(GFP_KERNEL | __GFP_ZERO, HOSTED_EXTENDED_ORDER);
	if (!area)
		return false;
	/* The host takes the standard form, where each part has its place. The first word says which have values. */
	memcpy((void *)area, state, STATE_LEGACY + sizeof(u64));
	has = *(const u64 *)(state + STATE_LEGACY + sizeof(u64)) & ~STATE_COMPACT;
	for (part = 2; part < STATE_PARTS; part++) {
		if (!(has & BIT(part)))
			continue;
		if (parts[part].aligned)
			at = ALIGN(at, 64);
		memcpy((void *)(area + parts[part].begins), state + at, parts[part].length);
		at += parts[part].length;
		length = max(length, parts[part].begins + parts[part].length);
	}
	*(u64 *)(area + STATE_LEGACY) |= STATE_FIRST;
	taken = hosted_host->guest_set_extended(thread->guest, __pa(area), length);
	free_pages(area, HOSTED_EXTENDED_ORDER);
	COUNT(BROUGHT);
	if (taken)
		thread->stale = false;
	return taken;
}

static bool state_home(void)
{
	local_irq_enable();
	return hosted_state_home(current);
}

bool hosted_state_home_here(void)
{
	return hosted_call_below(state_home, ((unsigned long)end_of(current) - HOSTED_DOOR_STACK) & ~15UL);
}

/*
 * Where a task is woken. The scheduler has it run on a processor that is idle, beside whoever wakes it, and that
 * takes a thread of the host's. A wake whose maker says that it is about to sleep (WF_SYNC: what is written to a
 * socket or a pipe, a transaction of the binder's) goes to the maker's own processor, if that can go on with the
 * task in the compartment. While the scheduler looks for a processor it hears that no idle one is there at once,
 * as of a processor whose hypervisor runs something else. A maker that did not sleep is not believed for a while.
 */
static DEFINE_PER_CPU(bool, stays);

bool hosted_cpu_is_far(void)
{
	return raw_cpu_read(stays);
}

static bool may_stay(struct task_struct *task)
{
	struct thread_struct *thread = &current->thread;

	if (!hosted_switching || !irqs_disabled() || in_interrupt() || is_idle_task(current) || !hosted_is_inside())
		return false;
	if (!task || !task->mm || task->mm != current->mm || !READ_ONCE(task->thread.kept) || task->ptrace ||
	    current->ptrace || !cpumask_test_cpu(hosted_this_cpu, task->cpus_ptr))
		return false;
	if (thread->doubted) {
		thread->doubted--;
		return false;
	}
	return true;
}

int __real_default_wake_function(wait_queue_entry_t *entry, unsigned int mode, int flags, void *key);
int __wrap_default_wake_function(wait_queue_entry_t *entry, unsigned int mode, int flags, void *key);

int __wrap_default_wake_function(wait_queue_entry_t *entry, unsigned int mode, int flags, void *key)
{
	struct task_struct *task = entry->private;
	int woken;

	if (!(flags & WF_SYNC) || !may_stay(task))
		return __real_default_wake_function(entry, mode, flags, key);
	/* Interrupts are off until it is over: no other wake hears of it. */
	this_cpu_write(stays, true);
	woken = __real_default_wake_function(entry, mode, flags, key);
	this_cpu_write(stays, false);
	if (woken && task_cpu(task) == hosted_this_cpu) {
		COUNT(STAYED);
		current->thread.stayed = local_clock();
	}
	return woken;
}
#endif

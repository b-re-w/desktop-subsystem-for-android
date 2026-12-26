// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Switching between two tasks, and the first code of the kernel and of a new task, in
 * WebAssembly.
 *
 * A task's stack is in two places. What has an address is on its kernel stack in memory, as on any
 * processor, and the compiler keeps where that stack is in the module's own `__stack_pointer`.
 * The calls it is in and their local values are on a stack of the browser's, which no code can
 * reach. So the browser switches that one: a task that leaves calls the host's `task_switch`, which
 * suspends the whole WebAssembly stack it is called on, and returns in the task when another one
 * switches to it (JavaScript Promise Integration). A new task gets a WebAssembly stack of its own
 * when the host calls hosted_task_begin() for it.
 *
 * One processor of the kernel runs in one instance of the module at a time, so `__stack_pointer`
 * is that processor's.
 */

#include <linux/init.h>
#include <linux/irqflags.h>
#include <linux/linkage.h>
#include <linux/preempt.h>
#include <linux/sched.h>
#include <linux/sched/debug.h>
#include <linux/sched/task.h>
#include <linux/sched/task_stack.h>

#include <asm/current.h>
#include <asm/host.h>
#include <asm/host_wasm.h>
#include <asm/irqflags.h>
#include <asm/processor.h>
#include <asm/stack.h>
#include <asm/switch_to.h>

/*
 * Suspends the calling task, whose kernel stack stands at `from`, and lets the one whose stack
 * stands at `to` go on, giving it `left`, the task that is suspended. Returns when a task switches to this one,
 * with the task that did. With `ended` this one never goes on, and the host forgets its stack.
 */
extern unsigned long hosted_task_switch(unsigned long from, unsigned long to, unsigned long left,
					unsigned long ended) HOSTED_IMPORT("task_switch");

asmlinkage void hosted_begin(const struct hosted_host *host) __noreturn;

static __always_inline unsigned long stack_pointer(void)
{
	unsigned long at;

	asm volatile(".globaltype __stack_pointer, i64\n\t"
		     "global.get __stack_pointer\n\t"
		     "local.set %0" : "=r"(at) : : "memory");
	return at;
}

static __always_inline void set_stack_pointer(unsigned long at)
{
	asm volatile(".globaltype __stack_pointer, i64\n\t"
		     "local.get %0\n\t"
		     "global.set __stack_pointer" : : "r"(at) : "memory");
}

/*
 * Where the host enters the kernel, once. The first task has a kernel stack of its own like every
 * task, and the kernel moves to it before anything else. Its last word names its task, as every
 * kernel stack's does (asm/current.h). It ends through the host's halt.
 */
HOSTED_EXPORT(hosted_start) void __init hosted_start(void)
{
	unsigned long *end = init_stack + THREAD_SIZE / sizeof(unsigned long);

	end[-HOSTED_STACK_TASK] = (unsigned long)&init_task;
	end[-HOSTED_STACK_IRQS_ON] = 0;
	end[-HOSTED_STACK_CPU] = 0;
	set_stack_pointer((unsigned long)(end - HOSTED_STACK_WORDS));
	hosted_begin(hosted_table());
}

/*
 * Where the Worker of a processor after the first enters the kernel, in an instance of the module of
 * its own, on the stack of the processor's idle task (kernel/smp.c).
 */
extern unsigned long hosted_starting_stack;
asmlinkage void hosted_secondary_begin(void);

void hosted_secondary_entry(const struct hosted_host *host);
void hosted_secondary_entry(const struct hosted_host *host)
{
	set_stack_pointer(hosted_starting_stack);
	hosted_secondary_begin();
}

/*
 * Where a new task begins, on a WebAssembly stack the host has just made for it: `at` is on the
 * task's kernel stack, where copy_thread() left its frame, and `left` is the task that switched
 * to it.
 */
static noinline void __noreturn task_begin(const struct hosted_switch_frame *frame,
					   struct task_struct *left)
{
	int (*fn)(void *arg) = frame->fn;
	void *arg = frame->arg;

	schedule_tail(left);
	/*
	 * A kernel thread's function returns only after it has made the task a guest process
	 * (kernel_execve), to go and run it.
	 */
	if (fn)
		fn(arg);
	hosted_guest();
}

HOSTED_EXPORT(hosted_task_begin) void hosted_task_begin(unsigned long at, unsigned long left)
{
	set_stack_pointer(at);
	task_begin((const struct hosted_switch_frame *)at, (struct task_struct *)left);
}

/* `take` is where the other task's stack stands: its frame when it is new. */
__sched struct task_struct *hosted_switch_stack(unsigned long *keep, unsigned long take,
						struct task_struct *left)
{
	unsigned long here = stack_pointer();
	unsigned long before;

	*keep = here;
	before = hosted_task_switch(here, take, (unsigned long)left,
				    READ_ONCE(left->__state) == TASK_DEAD);
	set_stack_pointer(here);
	return (struct task_struct *)before;
}

/*
 * A processor waits for another one, or for time to pass. No interrupt can break its loop off as
 * it would a processor's, so it takes those that wait here, if it takes any now, and its task gives
 * way if another should run, as when a machine's interrupt returns to the kernel's code.
 */
void hosted_relax(void)
{
	barrier();
	if (!hosted_irqs_on || !READ_ONCE(*hosted_irq_mine))
		return;
	hosted_irq_deliver_pending();
	if (IS_ENABLED(CONFIG_PREEMPTION) && need_resched() && !preempt_count())
		preempt_schedule();
}
EXPORT_SYMBOL(hosted_relax);

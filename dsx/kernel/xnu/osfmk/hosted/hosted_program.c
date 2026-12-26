/* SPDX-License-Identifier: Apache-2.0 */
/*
 * A program's thread between the kernel and its program: the host runs the program's code in its
 * compartment, and the thread is here whenever that code needs the kernel outside of it.
 */
#include <mach/mach_types.h>
#include <kern/ast.h>
#include <kern/debug.h>
#include <kern/misc_protos.h>
#include <kern/policy_internal.h>
#include <kern/processor.h>
#include <kern/recount.h>
#include <kern/sched_prim.h>
#include <kern/startup.h>
#include <kern/task.h>
#include <kern/thread.h>
#include <kern/thread_call.h>
#include <i386/cpu_data.h>
#include <i386/machine_routines.h>
#include <i386/seg.h>
#include <i386/thread.h>
#include <i386/trap.h>
#include <i386/trap_internal.h>
#include <mach/i386/thread_status.h>
#include <vm/pmap.h>
#include <vm/vm_map_internal.h>
#include <sys/signal.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_door.h>

extern void hosted_to_program(void) __attribute__((noreturn));
extern void psignal(void *proc, int signal);
extern void *proc_find(int process);
extern int proc_rele(void *proc);

/* What the thread's next run begins with. */
enum begins {
	WHOLE,          /* all the registers that the kernel has for it */
	RUNS_ON,        /* it runs, and an interrupt came for the processor meanwhile */
	ASKED,          /* it was taken from its program, and has something to ask */
};

/* The host has no thread for the program any more, or cannot have one. Interrupts are off before and after. */
static void
end_program(thread_t thread, const char *why)
{
	task_t task = get_threadtask(thread);

	if (task_is_initproc(task)) {
		panic("the first program ends: %s", why);
	}
	(void)ml_set_interrupts_enabled(TRUE);
	printf("dsx: a program ends (process %d): %s\n", task_pid(task), why);
	psignal(get_bsdtask_info(task), SIGKILL);
	/* The signal may be another thread's to take. This one takes it too, before it runs again. */
	act_set_astbsd(thread);
	(void)ml_set_interrupts_enabled(FALSE);
}

/* Has the host's thread be what the kernel has of it, but for its registers. NULL, or why it cannot be. */
static const char *
prepare(thread_t thread)
{
	struct hosted_thread *hosted;

	if (!hosted_thread_is_open(thread) && !hosted_thread_open(thread)) {
		return "the host cannot run a thread of it";
	}
	hosted = thread->machine.hosted;
	if (hosted->debug_changed) {
		const x86_debug_state64_t *debug = thread->machine.ids;
		unsigned long words[HOSTED_DEBUG_WORDS] = { 0 };

		hosted->debug_changed = false;
		if (debug != NULL) {
			words[0] = debug->dr0;
			words[1] = debug->dr1;
			words[2] = debug->dr2;
			words[3] = debug->dr3;
			words[4] = debug->dr7;
		}
		if (hosted_table->guest_debug(hosted->number, words) == 0) {
			return "the host does not take its breakpoints";
		}
	}
	if (hosted_vectors_owed(thread) && !hosted_vectors_give(thread)) {
		return "the host does not take its vector registers";
	}
	return NULL;
}

static bool
is_prepared(thread_t thread)
{
	return hosted_thread_is_open(thread) && !thread->machine.hosted->debug_changed &&
	       !hosted_vectors_owed(thread);
}

/*
 * Ends the program whose memory is `space`, as its process on the host is gone. One of its threads finds
 * that out as it is to run, and those that sleep would sleep on.
 */
static void
end_gone(unsigned long space)
{
	int process = 0;
	task_t task;
	void *proc;

	lck_mtx_lock(&tasks_threads_lock);
	queue_iterate(&tasks, task, task_t, tasks) {
		task_lock(task);
		if (task != kernel_task && task->map != VM_MAP_NULL && vm_map_pmap(task->map)->pm_space == space) {
			process = task_pid(task);
		}
		task_unlock(task);
		if (process != 0) {
			break;
		}
	}
	lck_mtx_unlock(&tasks_threads_lock);
	/* It may have ended meanwhile. */
	proc = process != 0 ? proc_find(process) : NULL;
	if (proc != NULL) {
		printf("dsx: a program ends (process %d): its process on the host is gone\n", process);
		psignal(proc, SIGKILL);
		proc_rele(proc);
	}
}

static thread_call_t gone_call;

static void
gone(__unused thread_call_param_t one, __unused thread_call_param_t two)
{
	unsigned long spaces[16];
	const unsigned long most = sizeof(spaces) / sizeof(spaces[0]);
	unsigned long count;

	do {
		count = hosted_table->spaces_gone(spaces, most);
		for (unsigned long i = 0; i < MIN(count, most); i++) {
			end_gone(spaces[i]);
		}
	} while (count == most);
}

static void
gone_call_make(void)
{
	gone_call = thread_call_allocate_with_options(gone, NULL, THREAD_CALL_PRIORITY_KERNEL,
	    THREAD_CALL_OPTIONS_ONCE);
}
STARTUP(THREAD_CALL, STARTUP_RANK_MIDDLE, gone_call_make);

void
hosted_programs_gone(void)
{
	(void)thread_call_enter(gone_call);
}

/*
 * The host let the thread go, so that it runs its program with no processor of the kernel's, and the kernel
 * has something for it or for the processor. A thread of this kernel's that does not run is not to run its
 * program either, so it is taken from there at once, and this returns when it is out.
 */
static void
take_back(struct hosted_thread *hosted)
{
	hosted_table->guest_take(hosted->number);
	for (;;) {
		(void)assert_wait((event_t)hosted, THREAD_UNINT);
		if (hosted_table->guest_wait(hosted->number, (unsigned long)hosted) == HOSTED_WAIT_ASKED) {
			clear_wait(current_thread(), THREAD_AWAKENED);
			return;
		}
		(void)thread_block(THREAD_CONTINUE_NULL);
	}
}

/*
 * Waits until the host's thread that was made is there, before any of the program's code runs. Nothing is
 * asked of it before. Whether it is there.
 */
bool
hosted_thread_begins(struct hosted_thread *hosted)
{
	struct hosted_all_registers registers;
	struct hosted_left left;

	bzero(&registers, sizeof(registers));
	for (;;) {
		(void)ml_set_interrupts_enabled(FALSE);
		hosted_table->guest_run(hosted->number, (unsigned long *)&registers, 0, &left);
		(void)ml_set_interrupts_enabled(TRUE);
		if (left.reason != HOSTED_LEFT_AWAY) {
			return left.reason == HOSTED_LEFT_INTERRUPT;
		}
		take_back(hosted);
	}
}

void
hosted_programs_came(void)
{
	unsigned long waiting[16];
	const unsigned long most = sizeof(waiting) / sizeof(waiting[0]);
	unsigned long count;

	do {
		count = hosted_table->guests_woken(waiting, most);
		for (unsigned long i = 0; i < MIN(count, most); i++) {
			thread_wakeup((event_t)waiting[i]);
		}
	} while (count == most);
}

/* All the registers of the thread, which left its program. False when it is gone. */
static bool
all_registers(struct hosted_thread *hosted, struct hosted_all_registers *registers)
{
	unsigned long told;

	/* Only another question about the thread can hold it, for as long as that takes. */
	while ((told = hosted_table->guest_registers(hosted->number, (unsigned long *)registers)) ==
	    HOSTED_REGISTERS_HELD) {
		__builtin_ia32_pause();
	}
	return told == HOSTED_REGISTERS_ALL;
}

/*
 * At the beginning of the thread's stack, with interrupts off (hosted_entry.s). While the program runs, its
 * thread's work in the compartment is on the same stack, HOSTED_LOOP_ROOM bytes further down. What this has
 * on the stack then has to fit in those.
 */
void
hosted_to_program(void)
{
	thread_t thread = current_thread();
	x86_saved_state_t *state = USER_STATE(thread);
	x86_saved_state64_t *own = saved_state64(state);
	enum begins begins = WHOLE;
	struct hosted_all_registers registers;
	struct hosted_left left;

	for (;;) {
		struct hosted_thread *hosted = thread->machine.hosted;
		unsigned long how = 0;
		const char *why;

		thread->iotier_override = THROTTLE_LEVEL_NONE;
		if (begins == WHOLE) {
			if (*ast_pending() != AST_NONE && (hosted == NULL || !hosted->lets_be)) {
				/* It lets interrupts in, and may end in thread_exception_return() again. */
				ast_taken_user();
				(void)ml_set_interrupts_enabled(FALSE);
				continue;
			}
			if (!is_prepared(thread)) {
				(void)ml_set_interrupts_enabled(TRUE);
				why = prepare(thread);
				(void)ml_set_interrupts_enabled(FALSE);
				if (why != NULL) {
					end_program(thread, why);
				}
				continue;
			}
			hosted->changed = false;
			hosted->lets_be = false;
			hosted_registers_to(&registers.general, state);
			registers.fs_base = hosted->fs_base;
			registers.gs_base = thread->machine.cthread_self;
			how = HOSTED_RUN_SET;
		}
		/*
		 * A host that carries out some calls itself lets a thread run on without a processor of the kernel's.
		 * The processor stays with it as long as nothing else is to be done.
		 */
		if (hosted_table->passes && begins != ASKED && *ast_pending() == AST_NONE) {
			how |= HOSTED_RUN_NEAR;
		}
		hosted->stack = thread->kernel_stack + kernel_stack_size -
		    sizeof(struct thread_kernel_state) - HOSTED_LOOP_ROOM;
		hosted->processor = current_cpu_datap();
		recount_enter_user();
		hosted_table->guest_run(hosted->number, (unsigned long *)&registers, how, &left);
		current_cpu_datap()->cpu_hosted_inside = 0;

		switch (left.reason) {
		case HOSTED_LEFT_INSIDE:
			if (!hosted_went_outside(thread, left.detail != 0)) {
				(void)printf("dsx: the kernel's code left a compartment at %#lx, with its stack at %#lx\n",
				    hosted->door.words[HOSTED_DOOR_IP], hosted->door.words[HOSTED_DOOR_SP]);
				end_program(thread, "the kernel cannot go on with its call");
			}
			/* Its work was done, and the program was about to go on. */
			recount_leave_user();
			begins = WHOLE;
			continue;
		case HOSTED_LEFT_RUNS_ON:
			/* The registers are those it had when the kernel last saw them. */
			hosted_take_from_program(own);
			begins = RUNS_ON;
			continue;
		case HOSTED_LEFT_AWAY:
			recount_leave_user();
			(void)ml_set_interrupts_enabled(TRUE);
			take_back(hosted);
			(void)ml_set_interrupts_enabled(FALSE);
			begins = ASKED;
			continue;
		case HOSTED_LEFT_SYSCALL:
		case HOSTED_LEFT_MEMORY:
		case HOSTED_LEFT_FAULT:
		case HOSTED_LEFT_INTERRUPT:
			break;
		default:
			recount_leave_user();
			end_program(thread, left.reason == HOSTED_LEFT_GONE ? "its process on the host is gone" :
			    "the host broke off a call that it carried out itself");
			begins = WHOLE;
			continue;
		}

		/*
		 * All of them, whatever it left for: a call of this kernel's changes the flags as well as its
		 * result, so the program goes on with registers that the kernel gives.
		 */
		begins = WHOLE;
		if (!all_registers(hosted, &registers)) {
			recount_leave_user();
			end_program(thread, "its process on the host is gone");
			continue;
		}
		hosted_registers_from(state, &registers.general);
		hosted->fs_base = registers.fs_base;
		if (left.reason == HOSTED_LEFT_INTERRUPT) {
			hosted_broken_off(thread, state);
			continue;
		}
		recount_leave_user();
		hosted_begins(thread);
		switch (left.reason) {
		case HOSTED_LEFT_SYSCALL:
			hosted->outside++;
			own->rax = registers.general.number;
			hosted_call(state);
		case HOSTED_LEFT_MEMORY:
			hosted_touch(state, left.address, left.detail);
			break;
		case HOSTED_LEFT_FAULT:
			own->isf.trapno = (uint16_t)left.detail;
			own->isf.err = 0;
			own->isf.cs = USER64_CS;
			hosted->dr6 = left.address;
			user_trap(state);
			break;
		}
		(void)ml_set_interrupts_enabled(FALSE);
	}
}

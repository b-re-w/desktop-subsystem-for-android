// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A task that runs a guest process: the host runs the process's code in its compartment, and
 * the task is here whenever that code needs the kernel.
 */

#include <linux/build_bug.h>
#include <linux/gfp.h>
#include <linux/mm.h>
#include <linux/nospec.h>
#include <linux/printk.h>
#include <linux/ptrace.h>
#include <linux/resume_user_mode.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/seccomp.h>
#include <linux/signal.h>
#include <linux/stddef.h>
#include <linux/uaccess.h>
#include <linux/uprobes.h>

#include <asm/host.h>
#include <asm/host_pages.h>
#include <asm/hw_breakpoint.h>
#include <asm/pass.h>
#include <asm/processor.h>
#include <asm/unistd.h>

typedef long (*hosted_syscall_t)(unsigned long, unsigned long, unsigned long,
				 unsigned long, unsigned long, unsigned long);
extern const hosted_syscall_t hosted_syscalls[];
extern const unsigned long hosted_syscall_count;

void hosted_regs_whole(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;

	BUILD_BUG_ON(offsetof(struct thread_struct, fsbase) !=
		     offsetof(struct thread_struct, regs) + sizeof(struct pt_regs));
	BUILD_BUG_ON(offsetof(struct thread_struct, gsbase) !=
		     offsetof(struct thread_struct, fsbase) + sizeof(unsigned long));
	BUILD_BUG_ON(sizeof(struct pt_regs) + 2 * sizeof(unsigned long) !=
		     HOSTED_REGISTERS * sizeof(unsigned long));

	unsigned long result = thread->regs.ax;

	if (thread->whole || !thread->guest)
		return;
	/* A thread that is gone has no registers to give: the next run ends the task. */
	if (hosted_host->guest_registers(thread->guest, (unsigned long *)&thread->regs))
		thread->whole = true;
	/*
	 * The thread still holds the call's number where the result goes; what the kernel has
	 * there is the result so far.
	 */
	if (thread->in_syscall)
		thread->regs.ax = result;
}

void hosted_regs_change(struct task_struct *task)
{
	hosted_regs_whole(task);
	task->thread.changed = true;
}

/* The calls that read registers the host does not hand over with a call. */
static bool needs_registers(unsigned long number)
{
	switch (number) {
	case __NR_rt_sigreturn:
	case __NR_clone:
	case __NR_fork:
	case __NR_vfork:
	case __NR_sigaltstack:
	case __NR_clone3:
		return true;
	}
	return false;
}

static void guest_syscall(struct pt_regs *regs)
{
	bool traced = test_thread_flag(TIF_SYSCALL_TRACE);
	bool step = test_thread_flag(TIF_SINGLESTEP);
	unsigned long number = regs->orig_ax;

	current->thread.in_syscall = true;
	regs->ax = -ENOSYS;
	if (traced || step || needs_registers(number))
		hosted_regs_whole(current);
	if (traced) {
		if (ptrace_report_syscall_entry(regs))
			return;
		number = regs->orig_ax;
	}
	/*
	 * After the debugger, as on x86-64: the filter judges the call that is made. What it says
	 * instead of a call it refuses is in ax. It may ask another process, which may change the
	 * call.
	 */
	if (secure_computing())
		goto done;
	number = regs->orig_ax;
	current_thread_info()->told = NULL;
	if (number < hosted_syscall_count) {
		number = array_index_nospec(number, hosted_syscall_count);
		hosted_pass_before(regs, number);
		regs->ax = hosted_syscalls[number](regs->di, regs->si, regs->dx,
						   regs->r10, regs->r8, regs->r9);
		hosted_pass_after(regs, number);
	}
done:
	/* The call was the one instruction of a step: that ends here, before the next one. */
	if (traced || step)
		ptrace_report_syscall_exit(regs, step);
}

/* The length of the instruction that makes a system call, to run it once more. */
#define SYSCALL_INSTRUCTION	2

static void guest_signals(struct pt_regs *regs)
{
	struct thread_struct *thread = &current->thread;
	struct ksignal signal;
	bool handled;

	hosted_regs_whole(current);
	handled = get_signal(&signal);
	/* A debugger that gave the thread other registers says so here: no call is made again. */
	if ((int)regs->orig_ax == -1)
		thread->in_syscall = false;
	if (handled) {
		bool step = test_thread_flag(TIF_SINGLESTEP);

		/* A handler runs: the call it broke off fails, or is made again after it. */
		if (thread->in_syscall) {
			switch ((long)regs->ax) {
			case -ERESTART_RESTARTBLOCK:
			case -ERESTARTNOHAND:
				regs->ax = -EINTR;
				break;
			case -ERESTARTSYS:
				if (!(signal.ka.sa.sa_flags & SA_RESTART)) {
					regs->ax = -EINTR;
					break;
				}
				fallthrough;
			case -ERESTARTNOINTR:
				regs->ax = regs->orig_ax;
				regs->ip -= SYSCALL_INSTRUCTION;
				break;
			}
			thread->in_syscall = false;
			thread->broke = false;
		}
		/* The handler's frame has the program's own flags, and a step ends at its entry. */
		if (step)
			user_disable_single_step(current);
		signal_setup_done(hosted_signal_frame(&signal, regs), &signal, step);
		thread->changed = true;
		return;
	}
	/* No handler runs: a call that a signal broke off is made again. */
	if (thread->in_syscall) {
		switch ((long)regs->ax) {
		case -ERESTARTNOHAND:
		case -ERESTARTSYS:
		case -ERESTARTNOINTR:
			regs->ax = regs->orig_ax;
			regs->ip -= SYSCALL_INSTRUCTION;
			thread->changed = true;
			break;
		case -ERESTART_RESTARTBLOCK:
			/*
			 * Where the host's kernel carries out restart_syscall itself, it goes on with
			 * the host's own call: one of this kernel's is made again here instead.
			 */
			if (hosted_host->passes && !thread->broke) {
				regs->orig_ax = __NR_restart_syscall;
				thread->restart_here = true;
				break;
			}
			regs->ax = __NR_restart_syscall;
			regs->ip -= SYSCALL_INSTRUCTION;
			thread->changed = true;
			break;
		}
		thread->in_syscall = false;
		thread->broke = false;
	}
	restore_saved_sigmask();
}

/* x86-64's page fault and the bits of its error code. */
#define HOSTED_PAGE_FAULT	14
#define HOSTED_FAULT_PRESENT	0x1
#define HOSTED_FAULT_WRITE	0x2
#define HOSTED_FAULT_USER	0x4
#define HOSTED_FAULT_FETCH	0x10

static void guest_memory(struct pt_regs *regs, const struct hosted_left *left)
{
	void __user *address = (void __user *)left->address;
	struct thread_struct *thread = &current->thread;
	int error = -EFAULT;

	/* Outside the addresses a process has, there is nothing the kernel could bring. */
	if (left->address >= hosted_user_start && left->address < hosted_user_end)
		error = hosted_user_fault(left->address, left->detail, true);
	/* What a handler reads of the fault: a page fault of user code, and how it touched. */
	thread->trap_nr = HOSTED_PAGE_FAULT;
	thread->cr2 = left->address;
	thread->error_code = HOSTED_FAULT_USER |
		(error == -EACCES ? HOSTED_FAULT_PRESENT : 0) |
		(left->detail & HOSTED_ACCESS_WRITE ? HOSTED_FAULT_WRITE : 0) |
		(left->detail & HOSTED_ACCESS_EXECUTE ? HOSTED_FAULT_FETCH : 0);
	switch (error) {
	case 0:
		return;
	case -ENOMEM:
		pagefault_out_of_memory();
		return;
	case -EACCES:
		hosted_regs_whole(current);
		force_sig_fault(SIGSEGV, SEGV_ACCERR, address);
		return;
	case -EIO:
		hosted_regs_whole(current);
		force_sig_fault(SIGBUS, BUS_ADRERR, address);
		return;
	default:
		hosted_regs_whole(current);
		force_sig_fault(SIGSEGV, SEGV_MAPERR, address);
	}
}

/* Whether an exception is a probe's: the breakpoint it stands at, or the step past it. */
static bool of_a_probe(struct pt_regs *regs, unsigned long vector)
{
#ifdef CONFIG_UPROBES
	if (vector == 3)
		return uprobe_pre_sstep_notifier(regs);
	if (vector == 1)
		return hosted_uprobe_repeats(regs) || uprobe_post_sstep_notifier(regs);
#endif
	return false;
}

/*
 * An exception of the processor in the process's code, as the signal x86-64 Linux sends. For the
 * debug exception, `status` is what the processor said of it, as DR6's bits.
 */
static void guest_fault(struct pt_regs *regs, unsigned long vector, unsigned long status)
{
	void __user *at;

	hosted_regs_whole(current);
	if (of_a_probe(regs, vector))
		return;
	current->thread.trap_nr = vector;
	current->thread.error_code = 0;
	at = (void __user *)regs->ip;
	switch (vector) {
	case 0:
		force_sig_fault(SIGFPE, FPE_INTDIV, at);
		break;
	case 1:
		/*
		 * Perf's events take the breakpoints that are theirs. A debugger's, or a step, is the
		 * debugger's SIGTRAP; a host that says nothing of the exception has it taken for a
		 * step, as before breakpoints.
		 */
		if (!hosted_debug_exception(regs, &status))
			break;
		force_sig_fault(SIGTRAP, status & HOSTED_DR6_TRAPS ? TRAP_HWBKPT : TRAP_TRACE, at);
		break;
	case 3:
		/* Without a place or a kind, as x86-64 reports a breakpoint. */
		force_sig(SIGTRAP);
		break;
	case 6:
		force_sig_fault(SIGILL, ILL_ILLOPN, at);
		break;
	case 12:
		force_sig_fault(SIGBUS, BUS_ADRERR, NULL);
		break;
	case 16:
	case 19:
		force_sig_fault(SIGFPE, FPE_FLTINV, at);
		break;
	case 17:
		force_sig_fault(SIGBUS, BUS_ADRALN, NULL);
		break;
	default:
		force_sig(SIGSEGV);
	}
}

/* Give the host's new thread the extended state its maker left for it. */
/*
 * The host let the thread go (HOSTED_LEFT_AWAY): the task waits, holding no processor, until
 * the thread asks for something, and the loop runs it again then. When the kernel wants the
 * thread first (a signal, or work for its way back to its code), the host takes it back, and it
 * asks; the task waits for that without heeding signals, which it has seen already.
 */
static void guest_away(struct thread_struct *thread)
{
	unsigned long wanted = _TIF_SIGPENDING | _TIF_NOTIFY_SIGNAL | _TIF_NOTIFY_RESUME |
			       _TIF_UPROBE;
	bool taken = false;

	for (;;) {
		unsigned long waited;

		set_current_state(taken ? TASK_IDLE : TASK_INTERRUPTIBLE);
		/* The host holds the task while it keeps it, for the interrupt that wakes it. */
		get_task_struct(current);
		waited = hosted_host->guest_wait(thread->guest, (unsigned long)current);
		if (waited != HOSTED_WAIT_KEPT)
			put_task_struct(current);
		if (waited == HOSTED_WAIT_ASKED)
			break;
		if (!taken && (read_thread_flags() & wanted)) {
			__set_current_state(TASK_RUNNING);
			hosted_host->guest_take(thread->guest);
			taken = true;
			continue;
		}
		schedule();
	}
	__set_current_state(TASK_RUNNING);
}

void hosted_guest_away(void)
{
	guest_away(&current->thread);
}

void hosted_guest_interrupt(void)
{
	unsigned long tasks[16];
	unsigned long count, at;

	do {
		count = hosted_host->guests_woken(tasks, ARRAY_SIZE(tasks));
		for (at = 0; at < count && at < ARRAY_SIZE(tasks); at++) {
			struct task_struct *task = (struct task_struct *)tasks[at];

			wake_up_process(task);
			/* The task still holds itself: this is never the last hold. */
			put_task_struct(task);
		}
	} while (count == ARRAY_SIZE(tasks));
}

static bool take_extended(struct thread_struct *thread)
{
	bool taken;

	if (!thread->extended)
		return true;
	taken = hosted_host->guest_set_extended(thread->guest, __pa(thread->extended),
						thread->extended_length);
	free_pages(thread->extended, HOSTED_EXTENDED_ORDER);
	thread->extended = 0;
	return taken;
}

void hosted_guest(void)
{
	struct thread_struct *thread = &current->thread;
	struct pt_regs *regs = &thread->regs;
	struct hosted_left left;
	bool asked = false;

	for (;;) {
		unsigned long work;

		/*
		 * The host's thread exists before anything is asked of it: a signal that waits
		 * for a new thread needs the thread's extended state for its frame.
		 */
		/*
		 * Interrupts are off from the look at what waits to the run: one that arrives
		 * in between is kept, and the host returns from the run at once for it.
		 */
		if (!thread->guest) {
			thread->guest = hosted_host->guest_open(current->mm->context.space);
			if (!thread->guest || !hosted_host_thread_pages() || !take_extended(thread)) {
				pr_err("hosted: the host cannot run a thread of this process\n");
				do_group_exit(SIGKILL);
			}
		}
		/*
		 * A thread that was let go and asked waits for its request to be taken, which the
		 * run does before anything else is asked of the thread.
		 */
		if (asked) {
			asked = false;
			local_irq_disable();
			goto run;
		}
		hosted_pass_enter();
		local_irq_disable();
		/* The breakpoints of the processor, when the host thread has others. */
		if (hosted_debug_owed(current)) {
			local_irq_enable();
			hosted_debug_give(current);
			continue;
		}
		work = read_thread_flags();
		if (work & _TIF_NEED_RESCHED) {
			local_irq_enable();
			schedule();
			continue;
		}
		/* Before signals: one that came meanwhile is for the thread after the instruction. */
		if (work & _TIF_UPROBE) {
			local_irq_enable();
			hosted_regs_change(current);
			uprobe_notify_resume(regs);
			continue;
		}
		if (work & (_TIF_SIGPENDING | _TIF_NOTIFY_SIGNAL)) {
			local_irq_enable();
			guest_signals(regs);
			continue;
		}
		if (work & _TIF_NOTIFY_RESUME) {
			local_irq_enable();
			if (IS_ENABLED(CONFIG_RSEQ))
				hosted_regs_whole(current);
			resume_user_mode_work(regs);
			continue;
		}
		/* A call of this kernel's own that a signal broke off, made again as it was. */
		if (thread->restart_here) {
			local_irq_enable();
			thread->restart_here = false;
			guest_syscall(regs);
			continue;
		}
run:
		thread->in_syscall = false;
		thread->broke = false;
		hosted_host->guest_run(thread->guest, (unsigned long *)regs, thread->changed,
				       &left);
		thread->whole = false;
		thread->changed = false;
		/* What waits is handled as interrupts come on again: it finds the process's code. */
		thread->broken_off = left.reason == HOSTED_LEFT_INTERRUPT;
		local_irq_enable();
		thread->broken_off = false;

		/* No system call: what reads the registers finds that in the call's number. */
		if (left.reason != HOSTED_LEFT_SYSCALL)
			regs->orig_ax = -1;
		switch (left.reason) {
		case HOSTED_LEFT_SYSCALL:
			guest_syscall(regs);
			break;
		case HOSTED_LEFT_MEMORY:
			guest_memory(regs, &left);
			break;
		case HOSTED_LEFT_FAULT:
			guest_fault(regs, left.detail, left.address);
			break;
		case HOSTED_LEFT_INTERRUPT:
			break;
		case HOSTED_LEFT_AWAY:
			guest_away(thread);
			asked = true;
			break;
		case HOSTED_LEFT_BROKEN:
			/* As if the thread had made the call here and a signal broke it off. */
			regs->orig_ax = left.address;
			regs->ax = left.detail;
			thread->in_syscall = true;
			thread->broke = true;
			if (!signal_pending(current)) {
				/*
				 * Nothing for the thread: the host's kernel makes the call again.
				 * The thread is given all its registers back, so every one is
				 * taken from the host first: those the run did not hand over
				 * would otherwise go back as they were before the run.
				 */
				hosted_regs_whole(current);
				regs->orig_ax = left.address;
				regs->ax = regs->orig_ax;
				regs->ip -= SYSCALL_INSTRUCTION;
				thread->changed = true;
				thread->in_syscall = false;
				thread->broke = false;
			}
			break;
		default:
			do_group_exit(SIGKILL);
		}
	}
}

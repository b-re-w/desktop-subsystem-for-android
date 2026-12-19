// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a guest process's thread leaves its code for, as x86-64 has it: its system call's
 * registers, and its exceptions as the signals x86-64 Linux sends.
 */

#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/signal.h>
#include <linux/uprobes.h>

#include <asm/host.h>
#include <asm/hw_breakpoint.h>
#include <asm/processor.h>
#include <asm/unistd.h>

/* The calls that read registers the host does not hand over with a call. */
bool hosted_syscall_needs_registers(long number)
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

/* The host wrote the call's number at orig_ax; the result is -ENOSYS until the call says else. */
void hosted_syscall_enter(struct pt_regs *regs)
{
	regs->ax = -ENOSYS;
}

/* The length of the instruction that makes a system call, to run it once more. */
#define SYSCALL_INSTRUCTION	2

void hosted_syscall_again(struct pt_regs *regs, bool restart_block)
{
	regs->ax = restart_block ? __NR_restart_syscall : regs->orig_ax;
	regs->ip -= SYSCALL_INSTRUCTION;
}

void hosted_no_syscall(struct pt_regs *regs)
{
	regs->orig_ax = -1;
}

/* The call's number is at orig_ax, where guest_syscall() reads it. */
void hosted_syscall_here(struct pt_regs *regs)
{
	regs->orig_ax = __NR_restart_syscall;
}

void hosted_syscall_broken(struct pt_regs *regs, unsigned long number, unsigned long result)
{
	regs->orig_ax = number;
	regs->ax = result;
}

/* x86-64's page fault and the bits of its error code. */
#define HOSTED_PAGE_FAULT	14
#define HOSTED_FAULT_PRESENT	0x1
#define HOSTED_FAULT_WRITE	0x2
#define HOSTED_FAULT_USER	0x4
#define HOSTED_FAULT_FETCH	0x10

void hosted_note_memory_fault(struct thread_struct *thread, unsigned long address,
			      unsigned int access, bool present)
{
	thread->trap_nr = HOSTED_PAGE_FAULT;
	thread->cr2 = address;
	thread->error_code = HOSTED_FAULT_USER |
		(present ? HOSTED_FAULT_PRESENT : 0) |
		(access & HOSTED_ACCESS_WRITE ? HOSTED_FAULT_WRITE : 0) |
		(access & HOSTED_ACCESS_EXECUTE ? HOSTED_FAULT_FETCH : 0);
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
void hosted_guest_fault(struct pt_regs *regs, const struct hosted_left *left)
{
	unsigned long vector = left->detail, status = left->address;
	void __user *at;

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

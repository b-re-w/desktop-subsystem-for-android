// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a guest process's thread leaves its code for, as ARM64 has it: its system call's
 * registers, and its exceptions, by their syndrome (ESR), as the signals ARM64's Linux sends.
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
	case __NR_sigaltstack:
	case __NR_clone3:
		return true;
	}
	return false;
}

/*
 * The host wrote the arguments at x0 to x5 and the number at x8. The result takes x0's place, so
 * the first argument is kept in orig_x0 too. A debugger at the call's start sees x0 as the
 * argument, as on ARM64's Linux.
 */
void hosted_syscall_enter(struct pt_regs *regs)
{
	regs->orig_x0 = regs->regs[0];
	regs->syscallno = regs->regs[8];
}

/* The length of SVC, to run it once more. */
#define SVC_INSTRUCTION		4

void hosted_syscall_again(struct pt_regs *regs, bool restart_block)
{
	regs->regs[0] = regs->orig_x0;
	if (restart_block)
		regs->regs[8] = __NR_restart_syscall;
	regs->pc -= SVC_INSTRUCTION;
}

void hosted_no_syscall(struct pt_regs *regs)
{
	regs->syscallno = -1;
}

/*
 * guest_syscall() takes the call's number from x8 and its first argument from x0, as the host
 * hands a call over, so both are put where the thread had them when it made the call.
 */
void hosted_syscall_here(struct pt_regs *regs)
{
	regs->regs[0] = regs->orig_x0;
	regs->regs[8] = __NR_restart_syscall;
}

/*
 * The host wrote the call's arguments, x8 and pc as for a call that comes here: x0 is still the
 * first argument, which the result takes the place of.
 */
void hosted_syscall_broken(struct pt_regs *regs, unsigned long number, unsigned long result)
{
	regs->orig_x0 = regs->regs[0];
	regs->syscallno = number;
	regs->regs[0] = result;
}

/* The exception classes of ESR (bits 31 to 26) that a program's code raises at EL0. */
#define ESR_CLASS(esr)		(((esr) >> 26) & 0x3f)
#define ESR_UNKNOWN		0x00
#define ESR_ILLEGAL_STATE	0x0e
#define ESR_SYSTEM		0x18
#define ESR_INSTRUCTION_ABORT	0x20
#define ESR_PC_ALIGNMENT	0x22
#define ESR_DATA_ABORT		0x24
#define ESR_SP_ALIGNMENT	0x26
#define ESR_FP_EXCEPTION	0x2c
#define ESR_BREAKPOINT		0x30
#define ESR_STEP		0x32
#define ESR_WATCHPOINT		0x34
#define ESR_BRK			0x3c
/* The instruction is 32 bits long. */
#define ESR_IL			(1UL << 25)
/* A data abort's write, and its fault status codes: translation, permission, alignment. */
#define ESR_WNR			(1UL << 6)
#define ESR_FSC(esr)		((esr) & 0x3f)
#define ESR_FSC_TRANSLATION_3	0x07
#define ESR_FSC_PERMISSION_3	0x0f
#define ESR_FSC_ALIGNMENT	0x21

/*
 * A touch of memory as ARM64 says it to a signal's handler (esr_context): an abort of EL0's
 * code with what was touched, and whether a page was there, at level 3 as the host's pages are.
 */
void hosted_note_memory_fault(struct thread_struct *thread, unsigned long address,
			      unsigned int access, bool present)
{
	unsigned long esr = ESR_IL | (present ? ESR_FSC_PERMISSION_3 : ESR_FSC_TRANSLATION_3);

	if (access & HOSTED_ACCESS_EXECUTE)
		esr |= (unsigned long)ESR_INSTRUCTION_ABORT << 26;
	else
		esr |= ((unsigned long)ESR_DATA_ABORT << 26) |
			(access & HOSTED_ACCESS_WRITE ? ESR_WNR : 0);
	thread->fault_address = address;
	thread->fault_code = esr;
}

/*
 * Whether a breakpoint instruction is a probe's: the one at the probe (BRK #5), or the one after
 * the instruction run from its other place (BRK #6).
 */
static bool of_a_probe(struct pt_regs *regs, unsigned long esr)
{
#ifdef CONFIG_UPROBES
	switch (esr & 0xffff) {
	case UPROBE_SWBP_INSN >> 5 & 0xffff:
		return uprobe_pre_sstep_notifier(regs);
	case HOSTED_UPROBE_BACK_INSN >> 5 & 0xffff:
		return uprobe_post_sstep_notifier(regs);
	}
#endif
	return false;
}

/* The code of the signal a trapped floating point exception gives, from its ISS bits. */
static int fp_code(unsigned long esr)
{
	if (esr & (1UL << 0))
		return FPE_FLTINV;
	if (esr & (1UL << 1))
		return FPE_FLTDIV;
	if (esr & (1UL << 2))
		return FPE_FLTOVF;
	if (esr & (1UL << 3))
		return FPE_FLTUND;
	if (esr & (1UL << 4))
		return FPE_FLTRES;
	return FPE_FLTUNK;
}

/*
 * An exception of the processor in the process's code, as the signal ARM64's Linux sends.
 * `left` holds what the processor said of it: its syndrome (ESR) in detail, and the address it
 * was about (FAR) where the exception has one.
 */
void hosted_guest_fault(struct pt_regs *regs, const struct hosted_left *left)
{
	unsigned long esr = left->detail, far = left->address;
	void __user *at = (void __user *)regs->pc;
	int code;

	if (ESR_CLASS(esr) == ESR_BRK && of_a_probe(regs, esr))
		return;
	current->thread.fault_code = esr;
	current->thread.fault_address = far;
	switch (ESR_CLASS(esr)) {
	case ESR_SYSTEM:
		/* A read of an ID register, which a program may make: the host's own value. */
		if (hosted_emulate_system(regs, esr))
			break;
		force_sig_fault(SIGILL, ILL_ILLOPC, at);
		break;
	case ESR_PC_ALIGNMENT:
		force_sig_fault(SIGBUS, BUS_ADRALN, at);
		break;
	case ESR_SP_ALIGNMENT:
		force_sig_fault(SIGBUS, BUS_ADRALN, (void __user *)regs->sp);
		break;
	case ESR_INSTRUCTION_ABORT:
	case ESR_DATA_ABORT:
		if (ESR_FSC(esr) == ESR_FSC_ALIGNMENT)
			force_sig_fault(SIGBUS, BUS_ADRALN, (void __user *)far);
		else
			force_sig_fault(SIGSEGV, SEGV_MAPERR, (void __user *)far);
		break;
	case ESR_FP_EXCEPTION:
		force_sig_fault(SIGFPE, fp_code(esr), at);
		break;
	case ESR_BREAKPOINT:
	case ESR_STEP:
	case ESR_WATCHPOINT:
		/*
		 * Perf's events take the breakpoints that are theirs. A debugger's, or a step, is
		 * the debugger's SIGTRAP.
		 */
		if (!hosted_debug_exception(regs, esr, far, &code))
			break;
		force_sig_fault(SIGTRAP, code,
				ESR_CLASS(esr) == ESR_WATCHPOINT ? (void __user *)far : at);
		break;
	case ESR_BRK:
		force_sig_fault(SIGTRAP, TRAP_BRKPT, at);
		break;
	default:
		/* An instruction the processor does not have, or a state it cannot run in. */
		force_sig_fault(SIGILL, ILL_ILLOPC, at);
	}
}

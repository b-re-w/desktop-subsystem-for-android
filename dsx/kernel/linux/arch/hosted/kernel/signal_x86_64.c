// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A signal's frame on a guest process's stack, as x86-64 programs know it: the handler is
 * entered with the frame below it, and rt_sigreturn puts back what the frame holds.
 *
 * The frame is x86-64 Linux's: the address the handler returns to, a ucontext with the
 * registers, the siginfo, and above them the thread's extended state as an XSAVE area in the
 * standard form. The registers are the kernel's; the extended state is the host's, which
 * writes it into pages of the kernel and takes it back from them.
 */

#include <linux/errno.h>
#include <linux/gfp.h>
#include <linux/kernel.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/signal.h>
#include <linux/string.h>
#include <linux/syscalls.h>
#include <linux/uaccess.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/processor-flags.h>
#include <asm/sigcontext.h>
#include <asm/ucontext.h>

struct rt_sigframe {
	char __user *pretcode;
	struct ucontext uc;
	struct siginfo info;
	/* The extended state is where uc.uc_mcontext.fpstate says. */
};

/* The stack below the stack pointer that x86-64 code may use without moving the pointer. */
#define RED_ZONE		128

/* An area's first part (what fxsave writes) and its header. */
#define EXTENDED_LEGACY		sizeof(struct _fpstate_64)
#define EXTENDED_HEADER		sizeof(struct _header)
/* The x87 and SSE parts: the ones an area of the first part alone has. */
#define EXTENDED_FIRST_PARTS	3UL

/* The flags a program may set for itself, and so the ones a frame may bring back. */
#define FLAGS_OF_USER	(X86_EFLAGS_AC | X86_EFLAGS_OF | X86_EFLAGS_DF | X86_EFLAGS_TF | \
			 X86_EFLAGS_SF | X86_EFLAGS_ZF | X86_EFLAGS_AF | X86_EFLAGS_PF | \
			 X86_EFLAGS_CF | X86_EFLAGS_RF)

/* Where an area keeps what the kernel says about it: bytes the processor leaves alone. */
static struct _fpx_sw_bytes *said_of(unsigned long area)
{
	return (struct _fpx_sw_bytes *)(area + offsetof(struct _fpstate_64, sw_reserved));
}

int hosted_signal_frame(struct ksignal *signal, struct pt_regs *regs)
{
	struct thread_struct *thread = &current->thread;
	sigset_t *blocked = sigmask_to_save();
	bool was_on_stack = on_sig_stack(regs->sp);
	struct rt_sigframe __user *frame;
	struct sigcontext *context;
	struct _fpx_sw_bytes *said;
	unsigned long area, length, sp, top, features = 0;
	void __user *extended;
	struct ucontext uc;
	int error = -EFAULT;

	/* x86-64 has no way back from a handler but the one the program names. */
	if (!(signal->ka.sa.sa_flags & SA_RESTORER))
		return -EFAULT;

	area = __get_free_pages(GFP_KERNEL, HOSTED_EXTENDED_ORDER);
	if (!area)
		return -ENOMEM;
	length = hosted_host->guest_extended(thread->guest, __pa(area),
					     HOSTED_EXTENDED_MOST - FP_XSTATE_MAGIC2_SIZE,
					     &features);
	if (length < EXTENDED_LEGACY + EXTENDED_HEADER ||
	    length > HOSTED_EXTENDED_MOST - FP_XSTATE_MAGIC2_SIZE)
		goto out;
	/*
	 * The first two parts always count, as in every frame of Linux: a handler that changes a control
	 * word there does not look at the header. The host writes out the values of one that has none.
	 */
	*(u64 *)(area + EXTENDED_LEGACY) |= EXTENDED_FIRST_PARTS;
	said = said_of(area);
	memset(said, 0, sizeof(*said));
	said->magic1 = FP_XSTATE_MAGIC1;
	said->extended_size = length + FP_XSTATE_MAGIC2_SIZE;
	said->xfeatures = features;
	said->xstate_size = length;
	*(u32 *)(area + length) = FP_XSTATE_MAGIC2;
	length += FP_XSTATE_MAGIC2_SIZE;

	top = sigsp(regs->sp - RED_ZONE, signal);
	sp = round_down(top - length, 64);
	extended = (void __user *)sp;
	sp -= sizeof(*frame);
	/* As after a call: the handler finds its return address at a multiple of 16 less 8. */
	sp = round_down(sp, 16) - 8;
	frame = (struct rt_sigframe __user *)sp;
	/* A frame that does not fit on the stack for signals is not written below it. */
	if ((was_on_stack || top != regs->sp - RED_ZONE) && !__on_sig_stack(sp))
		goto out;

	memset(&uc, 0, sizeof(uc));
	uc.uc_flags = UC_FP_XSTATE | UC_SIGCONTEXT_SS | UC_STRICT_RESTORE_SS;
	uc.uc_stack.ss_sp = (void __user *)current->sas_ss_sp;
	uc.uc_stack.ss_flags = sas_ss_flags(regs->sp);
	uc.uc_stack.ss_size = current->sas_ss_size;
	uc.uc_sigmask = *blocked;
	context = &uc.uc_mcontext;
	context->r8 = regs->r8;
	context->r9 = regs->r9;
	context->r10 = regs->r10;
	context->r11 = regs->r11;
	context->r12 = regs->r12;
	context->r13 = regs->r13;
	context->r14 = regs->r14;
	context->r15 = regs->r15;
	context->di = regs->di;
	context->si = regs->si;
	context->bp = regs->bp;
	context->bx = regs->bx;
	context->dx = regs->dx;
	context->ax = regs->ax;
	context->cx = regs->cx;
	context->sp = regs->sp;
	context->ip = regs->ip;
	context->flags = regs->flags;
	context->cs = regs->cs;
	context->ss = regs->ss;
	context->err = thread->error_code;
	context->trapno = thread->trap_nr;
	context->oldmask = blocked->sig[0];
	context->cr2 = thread->cr2;
	context->fpstate = (unsigned long)extended;

	if (copy_to_user(extended, (void *)area, length) ||
	    copy_to_user(&frame->uc, &uc, sizeof(uc)) ||
	    put_user((char __user *)signal->ka.sa.sa_restorer, &frame->pretcode))
		goto out;
	if (signal->ka.sa.sa_flags & SA_SIGINFO) {
		if (copy_siginfo_to_user(&frame->info, &signal->info))
			goto out;
	}

	regs->di = signal->sig;
	regs->si = (unsigned long)&frame->info;
	regs->dx = (unsigned long)&frame->uc;
	/* A handler may take any number of arguments: none of them is in a vector register. */
	regs->ax = 0;
	regs->ip = (unsigned long)signal->ka.sa.sa_handler;
	regs->sp = sp;
	regs->flags &= ~(X86_EFLAGS_DF | X86_EFLAGS_RF | X86_EFLAGS_TF);
	error = 0;
out:
	free_pages(area, HOSTED_EXTENDED_ORDER);
	return error;
}

/*
 * Gives the thread the extended state the frame holds. A frame without one leaves the thread
 * with what a processor starts with, and one whose area the kernel did not describe has the
 * first part alone.
 */
static bool extended_back(unsigned long from)
{
	void __user *extended = (void __user *)from;
	struct thread_struct *thread = &current->thread;
	unsigned long area, length = EXTENDED_LEGACY + EXTENDED_HEADER;
	struct _fpx_sw_bytes *said;
	bool taken = false;

	area = __get_free_pages(GFP_KERNEL | __GFP_ZERO, HOSTED_EXTENDED_ORDER);
	if (!area)
		return false;
	if (extended) {
		if (copy_from_user((void *)area, extended, EXTENDED_LEGACY))
			goto out;
		said = said_of(area);
		if (said->magic1 == FP_XSTATE_MAGIC1 &&
		    said->xstate_size >= EXTENDED_LEGACY + EXTENDED_HEADER &&
		    said->xstate_size <= HOSTED_EXTENDED_MOST - FP_XSTATE_MAGIC2_SIZE &&
		    said->extended_size >= said->xstate_size + FP_XSTATE_MAGIC2_SIZE) {
			length = said->xstate_size;
			if (copy_from_user((void *)(area + EXTENDED_LEGACY),
					   extended + EXTENDED_LEGACY,
					   length - EXTENDED_LEGACY + FP_XSTATE_MAGIC2_SIZE))
				goto out;
			if (*(u32 *)(area + length) != FP_XSTATE_MAGIC2)
				goto out;
		} else {
			*(u64 *)(area + EXTENDED_LEGACY) = EXTENDED_FIRST_PARTS;
		}
	}
	taken = hosted_host->guest_set_extended(thread->guest, __pa(area), length);
out:
	free_pages(area, HOSTED_EXTENDED_ORDER);
	return taken;
}

SYSCALL_DEFINE0(rt_sigreturn)
{
	struct thread_struct *thread = &current->thread;
	struct pt_regs *regs = &thread->regs;
	struct rt_sigframe __user *frame;
	struct sigcontext *context;
	struct ucontext uc;

	/* The handler returned through the frame's first word, which is gone from the stack. */
	frame = (struct rt_sigframe __user *)(regs->sp - sizeof(long));
	if (copy_from_user(&uc, &frame->uc, sizeof(uc)))
		goto bad;
	set_current_blocked(&uc.uc_sigmask);

	context = &uc.uc_mcontext;
	regs->r8 = context->r8;
	regs->r9 = context->r9;
	regs->r10 = context->r10;
	regs->r11 = context->r11;
	regs->r12 = context->r12;
	regs->r13 = context->r13;
	regs->r14 = context->r14;
	regs->r15 = context->r15;
	regs->di = context->di;
	regs->si = context->si;
	regs->bp = context->bp;
	regs->bx = context->bx;
	regs->dx = context->dx;
	regs->ax = context->ax;
	regs->cx = context->cx;
	regs->sp = context->sp;
	regs->ip = context->ip;
	/* The segments stay the kernel's: a guest process has one code and one stack segment. */
	regs->flags = (regs->flags & ~FLAGS_OF_USER) | (context->flags & FLAGS_OF_USER);

	if (!extended_back(context->fpstate))
		goto bad;
	if (restore_altstack(&frame->uc.uc_stack))
		goto bad;

	/* Not a call that returns a result: the thread goes on with exactly these registers. */
	thread->in_syscall = false;
	thread->changed = true;
	return regs->ax;
bad:
	force_sig(SIGSEGV);
	return 0;
}

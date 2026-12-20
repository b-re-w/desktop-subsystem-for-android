/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PTRACE_X86_64_H
#define _ASM_HOSTED_PTRACE_X86_64_H

#ifndef __ASSEMBLY__

/*
 * A guest process's registers, as its compartment hands them over when the process enters
 * the kernel. The order is the one x86-64 programs and debuggers know.
 */
struct pt_regs {
	unsigned long r15;
	unsigned long r14;
	unsigned long r13;
	unsigned long r12;
	unsigned long bp;
	unsigned long bx;
	unsigned long r11;
	unsigned long r10;
	unsigned long r9;
	unsigned long r8;
	unsigned long ax;
	unsigned long cx;
	unsigned long dx;
	unsigned long si;
	unsigned long di;
	unsigned long orig_ax;
	unsigned long ip;
	unsigned long cs;
	unsigned long flags;
	unsigned long sp;
	unsigned long ss;
};

/*
 * A guest process always has a code segment, and the kernel's code has none: an interrupt of
 * the kernel's own code has a pt_regs whose cs is 0.
 */
#define user_mode(regs)			((regs)->cs != 0)
#define HOSTED_KERNEL_REGS_INIT		{ }

#define instruction_pointer(regs)	((regs)->ip)
#define hosted_stack_of(regs)		((regs)->sp)
#define frame_pointer(regs)		((regs)->bp)

static inline void instruction_pointer_set(struct pt_regs *regs, unsigned long ip)
{
	regs->ip = ip;
}

/* The kernel's own code at `at`, with its frame at `fp`; cs stays 0: not a guest's. */
#define hosted_caller_regs(registers, at, fp)					\
do {										\
	(registers)->ip = (at);							\
	(registers)->bp = (fp);							\
	(registers)->sp = (fp);							\
} while (0)

static inline unsigned long regs_return_value(struct pt_regs *regs)
{
	return regs->ax;
}

#endif /* __ASSEMBLY__ */

#endif

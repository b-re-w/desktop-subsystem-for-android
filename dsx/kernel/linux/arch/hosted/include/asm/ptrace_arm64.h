/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PTRACE_ARM64_H
#define _ASM_HOSTED_PTRACE_ARM64_H

#ifndef __ASSEMBLY__

#include <linux/types.h>

/*
 * A guest process's registers, as its compartment hands them over when the process enters
 * the kernel: the 31 general registers, the stack pointer, where the code is and the state of
 * the processor there (PSTATE, as SPSR has it), in the order ARM64 programs and debuggers know
 * (struct user_pt_regs). After them, what the kernel keeps of a system call: its first
 * argument, which its result takes the place of, and its number, or -1 when the thread did not
 * leave for one.
 */
struct pt_regs {
	union {
		struct user_pt_regs user_regs;
		struct {
			u64 regs[31];
			u64 sp;
			u64 pc;
			u64 pstate;
		};
	};
	u64 orig_x0;
	s64 syscallno;
};

/*
 * A guest process's code runs at EL0. The kernel's own code has no exception level of its own,
 * and its registers say EL1 (the host writes so of an interrupt of the kernel's code, and
 * hosted_kernel_regs says it), so they are never taken for a guest process's.
 */
#define user_mode(regs)			(((regs)->pstate & PSR_MODE_MASK) == PSR_MODE_EL0t)
#define HOSTED_KERNEL_REGS_INIT		{ .pstate = PSR_MODE_EL1h }

#define instruction_pointer(regs)	((regs)->pc)
#define hosted_stack_of(regs)		((regs)->sp)
#define frame_pointer(regs)		((regs)->regs[29])

static inline void instruction_pointer_set(struct pt_regs *regs, unsigned long pc)
{
	regs->pc = pc;
}

/* The kernel's own code at `pc`, with its frame at `fp`, at EL1: not a guest's. */
#define hosted_caller_regs(registers, at, fp)					\
do {										\
	(registers)->pc = (at);							\
	(registers)->regs[29] = (fp);						\
	(registers)->sp = (fp);							\
	(registers)->pstate = PSR_MODE_EL1h;					\
} while (0)

static inline unsigned long regs_return_value(struct pt_regs *regs)
{
	return regs->regs[0];
}

#endif /* __ASSEMBLY__ */

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PTRACE_H
#define _ASM_HOSTED_PTRACE_H

#include <uapi/asm/ptrace.h>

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
 * An interrupt that the host brings to the kernel's own code has a pt_regs of what that code
 * had, on its stack (kernel/interrupt.S). One that the kernel takes as it turns interrupts on
 * is given this one, which holds nothing and only says "not a guest process": a guest process
 * always has a code segment, and the kernel's code has none.
 */
extern struct pt_regs hosted_kernel_regs;
#define user_mode(regs)			((regs)->cs != 0)

#define instruction_pointer(regs)	((regs)->ip)
/*
 * Where a guest process's stack is. The host does not hand the stack pointer over when the
 * process leaves its code, so the current task's is asked of the host the first time it is
 * needed (for a sample of perf's, its stack too).
 */
#ifdef CONFIG_PERF_EVENTS
unsigned long hosted_user_stack_pointer(struct pt_regs *regs);
#define user_stack_pointer(regs)	hosted_user_stack_pointer(regs)
#else
#define user_stack_pointer(regs)	((regs)->sp)
#endif
#define frame_pointer(regs)		((regs)->bp)
#define profile_pc(regs)		instruction_pointer(regs)

static inline void instruction_pointer_set(struct pt_regs *regs, unsigned long ip)
{
	regs->ip = ip;
}

static inline unsigned long regs_return_value(struct pt_regs *regs)
{
	return regs->ax;
}

/* The register a name says, as its place in struct pt_regs, and what is at such a place. */
int regs_query_register_offset(const char *name);
static inline unsigned long regs_get_register(struct pt_regs *regs, unsigned int offset)
{
	if (offset > sizeof(*regs) - sizeof(unsigned long))
		return 0;
	return *(unsigned long *)((char *)regs + offset);
}

#define current_pt_regs()	task_pt_regs(current)

/* The trap flag makes a guest process's code leave after each instruction. */
#define arch_has_single_step()	(1)

#endif /* __ASSEMBLY__ */

#endif

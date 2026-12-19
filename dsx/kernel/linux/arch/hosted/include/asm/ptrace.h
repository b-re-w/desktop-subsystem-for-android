/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PTRACE_H
#define _ASM_HOSTED_PTRACE_H

#include <uapi/asm/ptrace.h>

/* struct pt_regs: a guest process's registers, in the order of the host's processor. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/ptrace_arm64.h>
#else
#include <asm/ptrace_x86_64.h>
#endif

#ifndef __ASSEMBLY__

/*
 * An interrupt that the host brings to the kernel's own code has a pt_regs of what that code
 * had, on its stack (kernel/interrupt_*.S). One that the kernel takes as it turns interrupts on
 * is given this one, which holds nothing and only says "not a guest process" (user_mode()).
 */
extern struct pt_regs hosted_kernel_regs;

/*
 * Where a guest process's stack is. The host does not hand the stack pointer over when the
 * process leaves its code, so the current task's is asked of the host the first time it is
 * needed (for a sample of perf's, its stack too).
 */
#ifdef CONFIG_PERF_EVENTS
unsigned long hosted_user_stack_pointer(struct pt_regs *regs);
#define user_stack_pointer(regs)	hosted_user_stack_pointer(regs)
#else
#define user_stack_pointer(regs)	hosted_stack_of(regs)
#endif
#define profile_pc(regs)		instruction_pointer(regs)

/* The register a name says, as its place in struct pt_regs, and what is at such a place. */
int regs_query_register_offset(const char *name);
static inline unsigned long regs_get_register(struct pt_regs *regs, unsigned int offset)
{
	if (offset > sizeof(*regs) - sizeof(unsigned long))
		return 0;
	return *(unsigned long *)((char *)regs + offset);
}

#define current_pt_regs()	task_pt_regs(current)

/* The processor can have a guest process's code leave after each instruction. */
#define arch_has_single_step()	(1)

#endif /* __ASSEMBLY__ */

#endif

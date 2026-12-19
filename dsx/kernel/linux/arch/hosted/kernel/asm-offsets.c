// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What assembly needs to know from C.
 */

#include <linux/kbuild.h>
#include <linux/stddef.h>
#include <linux/thread_info.h>

#include <asm/ptrace.h>

int main(void)
{
	/* The size of a task's kernel stack. */
	DEFINE(HOSTED_THREAD_SIZE, THREAD_SIZE);
	/* Where the registers an interrupt of the kernel's own code gives back are kept. */
#ifdef CONFIG_HOSTED_ARM64
	OFFSET(HOSTED_PT_REGS, pt_regs, regs);
	OFFSET(HOSTED_PT_SP, pt_regs, sp);
	OFFSET(HOSTED_PT_PC, pt_regs, pc);
	OFFSET(HOSTED_PT_PSTATE, pt_regs, pstate);
	DEFINE(HOSTED_PT_SIZE, sizeof(struct pt_regs));
#else
	OFFSET(HOSTED_PT_AX, pt_regs, ax);
	OFFSET(HOSTED_PT_CX, pt_regs, cx);
	OFFSET(HOSTED_PT_DX, pt_regs, dx);
	OFFSET(HOSTED_PT_SI, pt_regs, si);
	OFFSET(HOSTED_PT_DI, pt_regs, di);
	OFFSET(HOSTED_PT_R8, pt_regs, r8);
	OFFSET(HOSTED_PT_R9, pt_regs, r9);
	OFFSET(HOSTED_PT_R10, pt_regs, r10);
	OFFSET(HOSTED_PT_R11, pt_regs, r11);
	OFFSET(HOSTED_PT_SP, pt_regs, sp);
#endif
	return 0;
}

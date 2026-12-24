/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Where a signal's handler returns to when its program named no way back: it makes
 * rt_sigreturn. A debugger and an unwinder know the frame of a signal by exactly these two
 * instructions, and an unwinder looks one instruction before the address a function returns to,
 * so the one before is no part of another function. It has no unwind table, or an unwinder
 * would go by that and not see the signal's frame.
 */

#include <asm/unistd.h>

	.text
	.balign	16
	nop
	.globl	__kernel_rt_sigreturn
	.type	__kernel_rt_sigreturn, %function
__kernel_rt_sigreturn:
	mov	x8, #__NR_rt_sigreturn
	svc	#0
	.size	__kernel_rt_sigreturn, . - __kernel_rt_sigreturn

	.section .note.GNU-stack, "", %progbits

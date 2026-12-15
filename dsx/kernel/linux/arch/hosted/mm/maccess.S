/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Reading and writing memory of the kernel that may not be there.
 */

#include <linux/errno.h>
#include <linux/linkage.h>

	.text

/*
 * int hosted_try_copy(void *to, const void *from, unsigned long count)
 *
 * Copies `count` bytes of the kernel's address space and returns 0, or -EFAULT when some of
 * them cannot be read or written; those before may have been copied then. A touch of memory
 * that is not there ends the kernel, but the host was told of the one instruction here that
 * may make one (fault_continue), and has the processor go on at hosted_try_failed instead.
 * Nothing is on the stack, so it returns from there as it would have from here.
 */
SYM_FUNC_START(hosted_try_copy)
	movq	%rdx, %rcx
SYM_INNER_LABEL(hosted_try_begin, SYM_L_GLOBAL)
	rep movsb
SYM_INNER_LABEL(hosted_try_end, SYM_L_GLOBAL)
	xorl	%eax, %eax
	ret
SYM_INNER_LABEL(hosted_try_failed, SYM_L_GLOBAL)
	movl	$-EFAULT, %eax
	ret
SYM_FUNC_END(hosted_try_copy)

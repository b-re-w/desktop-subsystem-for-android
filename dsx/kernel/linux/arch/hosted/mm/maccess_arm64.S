/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Reading and writing memory of the kernel that may not be there, on ARM64.
 */

#include <linux/errno.h>
#include <linux/linkage.h>

	.text

/*
 * int hosted_touch_copy(void *to, const void *from, unsigned long count)
 *
 * Copies `count` bytes of the kernel's address space and returns 0, or -EFAULT when some of
 * them cannot be read or written; those before may have been copied then. A touch of memory
 * that is not there ends the kernel, but the host was told of the instructions from
 * hosted_try_begin to hosted_try_end, which may make one (fault_continue), and has the
 * processor go on at hosted_try_failed instead. Neither function has anything on the stack, and
 * neither changes the link register, so both return from there as they would have from where
 * they were.
 */
SYM_FUNC_START(hosted_touch_copy)
SYM_INNER_LABEL(hosted_try_begin, SYM_L_GLOBAL)
	cbz	x2, 2f
	/* Eight bytes at a time while eight are left, then the rest one at a time. */
1:	cmp	x2, #8
	b.lo	3f
	ldr	x3, [x1], #8
	str	x3, [x0], #8
	sub	x2, x2, #8
	b	1b
3:	cbz	x2, 2f
	ldrb	w3, [x1], #1
	strb	w3, [x0], #1
	sub	x2, x2, #1
	b	3b
2:	mov	w0, #0
	ret
SYM_FUNC_END(hosted_touch_copy)

/*
 * int hosted_touch_cmpxchg(u32 *word, u32 *old, u32 new)
 *
 * Puts `new` in the word if it holds `*old`, in one step that orders every access before it
 * and after it, and what it held in `*old`. Returns 0, or -EFAULT when the word cannot be read
 * or written.
 */
SYM_FUNC_START(hosted_touch_cmpxchg)
	ldr	w4, [x1]
1:	ldaxr	w3, [x0]
	cmp	w3, w4
	b.ne	2f
	stlxr	w5, w2, [x0]
	cbnz	w5, 1b
2:	dmb	ish
SYM_INNER_LABEL(hosted_try_end, SYM_L_GLOBAL)
	str	w3, [x1]
	mov	w0, #0
	ret
SYM_INNER_LABEL(hosted_try_failed, SYM_L_GLOBAL)
	mov	w0, #-EFAULT
	ret
SYM_FUNC_END(hosted_touch_cmpxchg)

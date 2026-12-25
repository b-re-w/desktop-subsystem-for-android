/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * memcpy() and memmove() for ARM64.
 *
 * The kernel's own (arch/arm64/lib/memcpy.S) keeps bytes in x15, and in every other register a function
 * may use. Here no code keeps a value in x15: it carries the address that an interrupt returns to
 * (kernel/interrupt_arm64.S). So these are written without it. Nor is there a way chosen for some
 * processors as the kernel starts, for which it would have to write to its code.
 */

#include <linux/export.h>
#include <linux/linkage.h>

	.text

/*
 * void *memmove(void *to, const void *from, size_t count)
 *
 * x0 stays what is returned, and x3 is where the bytes go.
 */
SYM_FUNC_START(memmove)
	sub	x4, x0, x1
	/* As one number without a sign: `to` is before `from`, or behind all of it. */
	cmp	x4, x2
	b.hs	memcpy
	mov	x3, x0
	cmp	x2, #64
	b.ls	.Lfew

	/* From the end on, until no more than 64 bytes are left at the beginning. */
	add	x12, x1, x2
	add	x13, x0, x2
.Lbackwards:
	ldp	x4, x5, [x12, #-16]
	ldp	x6, x7, [x12, #-32]
	ldp	x8, x9, [x12, #-48]
	ldp	x10, x11, [x12, #-64]!
	stp	x4, x5, [x13, #-16]
	stp	x6, x7, [x13, #-32]
	stp	x8, x9, [x13, #-48]
	stp	x10, x11, [x13, #-64]!
	sub	x2, x2, #64
	cmp	x2, #64
	b.hi	.Lbackwards
	b	.Lfew
SYM_FUNC_END(memmove)
EXPORT_SYMBOL(memmove)

/*
 * void *memcpy(void *to, const void *from, size_t count)
 *
 * Also for bytes that overlap when `to` is before `from`: nothing is written over before it was read.
 */
SYM_FUNC_START(memcpy)
	mov	x3, x0
	cmp	x2, #64
	b.ls	.Lfew
.Lforwards:
	ldp	x4, x5, [x1]
	ldp	x6, x7, [x1, #16]
	ldp	x8, x9, [x1, #32]
	ldp	x10, x11, [x1, #48]
	add	x1, x1, #64
	stp	x4, x5, [x3]
	stp	x6, x7, [x3, #16]
	stp	x8, x9, [x3, #32]
	stp	x10, x11, [x3, #48]
	add	x3, x3, #64
	sub	x2, x2, #64
	cmp	x2, #64
	b.hi	.Lforwards

	/* Up to 64 bytes: the first and the last of them, which may be some twice, all read before one is
	   written. */
.Lfew:
	add	x12, x1, x2
	add	x13, x3, x2
	cmp	x2, #32
	b.ls	.Lunder_33
	ldp	x4, x5, [x1]
	ldp	x6, x7, [x1, #16]
	ldp	x8, x9, [x12, #-32]
	ldp	x10, x11, [x12, #-16]
	stp	x4, x5, [x3]
	stp	x6, x7, [x3, #16]
	stp	x8, x9, [x13, #-32]
	stp	x10, x11, [x13, #-16]
	ret
.Lunder_33:
	cmp	x2, #16
	b.lo	.Lunder_16
	ldp	x4, x5, [x1]
	ldp	x6, x7, [x12, #-16]
	stp	x4, x5, [x3]
	stp	x6, x7, [x13, #-16]
	ret
.Lunder_16:
	cmp	x2, #8
	b.lo	.Lunder_8
	ldr	x4, [x1]
	ldr	x5, [x12, #-8]
	str	x4, [x3]
	str	x5, [x13, #-8]
	ret
.Lunder_8:
	cmp	x2, #4
	b.lo	.Lunder_4
	ldr	w4, [x1]
	ldr	w5, [x12, #-4]
	str	w4, [x3]
	str	w5, [x13, #-4]
	ret
.Lunder_4:
	cmp	x2, #2
	b.lo	.Lunder_2
	ldrh	w4, [x1]
	ldrh	w5, [x12, #-2]
	strh	w4, [x3]
	strh	w5, [x13, #-2]
	ret
.Lunder_2:
	cbz	x2, .Lnone
	ldrb	w4, [x1]
	strb	w4, [x3]
.Lnone:
	ret
SYM_FUNC_END(memcpy)
EXPORT_SYMBOL(memcpy)

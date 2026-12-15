/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_FUTEX_H
#define _ASM_HOSTED_FUTEX_H

#include <linux/compiler.h>
#include <linux/types.h>

/*
 * Changes to a word of the current process that its threads change too, each done as one step.
 * The kernel calls both with page faults off: -EFAULT when the page is not at hand, and the
 * kernel then brings it and asks again; -EIO when the host cannot read it.
 */

/* Put `newval` in the word if it holds `oldval`; what it held goes to `uval`. */
int futex_atomic_cmpxchg_inatomic(u32 *uval, u32 __user *uaddr, u32 oldval, u32 newval);

/* Do a FUTEX_OP_* on the word with `oparg`; what it held before goes to `oval`. */
int arch_futex_atomic_op_inuser(int op, u32 oparg, int *oval, u32 __user *uaddr);

#endif

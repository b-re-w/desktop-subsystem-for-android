/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ARCHRANDOM_H
#define _ASM_HOSTED_ARCHRANDOM_H

#include <linux/types.h>

/*
 * The kernel's random numbers grow from the host's. Nothing else here is hard to foresee: the
 * kernel starts the same way each time, and has no device whose moments it could collect.
 */
size_t hosted_random(unsigned long *words, size_t count);

static inline size_t __must_check arch_get_random_longs(unsigned long *words, size_t count)
{
	return 0;
}

static inline size_t __must_check arch_get_random_seed_longs(unsigned long *words, size_t count)
{
	return hosted_random(words, count);
}

#endif

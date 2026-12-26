/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ANSWERS_H
#define _ASM_HOSTED_ANSWERS_H

#include <linux/types.h>

/* How a copy between the kernel and a program's memory went, up to where it stopped. */
struct hosted_copy_way {
	/* It began in the program's compartment, and as many bytes were done there. */
	bool inside;
	unsigned long direct;
	/* What the last fault of the kernel's own for a page of it came to. */
	int error;
	/* Of the last page: its bytes were not the kernel's, the host had no memory for them, or lost them. */
	bool elsewhere, refused, lost;
};

#ifdef CONFIG_HOSTED_TEST_ANSWERS
/*
 * A copy for the current task stopped at `address` with `left` of its `count` bytes to do. Says so in the
 * log when the program has memory there that may be used so: the call fails for no reason of its own.
 */
void hosted_say_short(unsigned long address, unsigned long left, unsigned long count, bool write,
		      const struct hosted_copy_way *way);
/* The call that begins: an error that the program has Android's logger write goes to the kernel's log too. */
void hosted_say_logged(long number, const unsigned long *arguments);
#else
static inline void hosted_say_short(unsigned long address, unsigned long left, unsigned long count,
				    bool write, const struct hosted_copy_way *way)
{
}

static inline void hosted_say_logged(long number, const unsigned long *arguments)
{
}
#endif

#endif

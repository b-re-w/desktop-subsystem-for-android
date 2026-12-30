/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_OFF_H
#define _ASM_HOSTED_OFF_H

/*
 * Short ways of the kernel's code in a compartment that whoever looks for a fault has it do without, one by one:
 * hosted_off= on the kernel's command line, with the names below and a comma between two of them. The kernel then
 * goes the way it went before there was the short one.
 */

#include <linux/types.h>

/* room: a new page goes into the program's tables without its process being asked first. */
#define HOSTED_OFF_ROOM		(1UL << 0)
/* copy: UFFDIO_COPY copies its page in the compartment. */
#define HOSTED_OFF_COPY		(1UL << 1)
/* take: a page is taken from the program there, and given back with the next thing it leaves for. */
#define HOSTED_OFF_TAKE		(1UL << 2)
/* unwrite: the right to write is taken from a page there. */
#define HOSTED_OFF_UNWRITE	(1UL << 3)
/* write: the right to write is given to a page there. */
#define HOSTED_OFF_WRITE	(1UL << 4)
/* spin: who wants a mutex or a semaphore waits awake for a moment. */
#define HOSTED_OFF_SPIN		(1UL << 5)

extern unsigned long hosted_off;

static __always_inline bool hosted_is_off(unsigned long way)
{
	return unlikely(hosted_off & way);
}

#endif

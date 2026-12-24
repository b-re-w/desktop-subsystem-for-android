/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The room that the guest's files take of the host's volume, and what they leave of it (taken.c).
 */
#ifndef _HOSTED_TAKEN_H
#define _HOSTED_TAKEN_H

#include <linux/atomic.h>
#include <linux/sizes.h>
#include <linux/types.h>

/*
 * What of the free room of the host's volume the guest never takes, and does not see. So its writes
 * end, with its storage full, before the volume is full: the host's own programs have that much
 * left, and what was given room but is not on the volume yet has it there.
 */
#define HOST_KEEPS	SZ_512M

/*
 * How much files take before the host is asked again. Its other programs write meanwhile, and nothing
 * tells the kernel. So this is the most that files take of what is the host's.
 */
#define TAKEN_STEP	SZ_16M

struct taken {
	/* Bytes that files were given room for since this began, and what that may come to. */
	atomic64_t bytes;
	u64 most;
};

/*
 * Asks the host how large its volume is and how much of it is free. `waiting` is how many bytes are to
 * be written that have been given room already. Returns an error or 0.
 */
typedef long (*taken_ask_t)(void *of, u64 *waiting, unsigned long *total, unsigned long *free);

/* How large the volume is, and how much of it is free for the guest. */
long taken_look(struct taken *taken, taken_ask_t ask, void *of, unsigned long *total,
		unsigned long *free);
/* Takes room for `length` bytes: 0, -ENOSPC when the volume has no more for the guest, or an error. */
long taken_take(struct taken *taken, u64 length, taken_ask_t ask, void *of);
/* Gives back what was taken for `length` bytes that were not given room after all. */
void taken_back(struct taken *taken, u64 length);

#endif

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
 * left, and what is being written but is not on the volume yet has it there.
 */
#define HOST_KEEPS	SZ_512M

/*
 * How much files take before the host is asked again. Its other programs write meanwhile, and nothing
 * tells the kernel. So this is the most that files take of what is the host's.
 */
#define TAKEN_STEP	SZ_16M

struct taken {
	/* Bytes that files were given room for since this began. */
	atomic64_t bytes;
	/* What that may come to for any program, and for one that may have all there is. */
	u64 most, all;
};

struct taken_answer {
	/* How large the host's volume is, and how much of it is free. */
	unsigned long total, free;
	/* How many bytes have been given room already that the host still says are free. */
	u64 waiting;
	/* How much of what is free only some programs may have. */
	u64 kept;
	/* How many bytes files let go of that the host does not say are free yet, and will soon. */
	u64 coming;
};

/* Asks the host. Returns an error or 0. */
typedef long (*taken_ask_t)(void *of, struct taken_answer *answer);
/* Whether who runs now may have what is kept too. It is asked only when nothing else is left. */
typedef bool (*taken_may_t)(void *of);

/*
 * How large the volume is, and how much of it is free for the guest, with what is kept and with what is
 * coming. Who asks for more than there is without that is refused it by taken_take(), waits until it came,
 * and asks again.
 */
long taken_look(struct taken *taken, taken_ask_t ask, void *of, struct taken_answer *answer);
/* Takes room for `length` bytes: 0, -ENOSPC when the volume has no more for who runs now, or an error. */
long taken_take(struct taken *taken, u64 length, taken_ask_t ask, taken_may_t may, void *of);
/* Gives back what was taken for `length` bytes that were not given room after all. */
void taken_back(struct taken *taken, u64 length);

#endif

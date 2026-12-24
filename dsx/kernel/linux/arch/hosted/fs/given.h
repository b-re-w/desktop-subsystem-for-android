/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The pages of files that programs were given room for and wrote nothing to yet (given.c).
 */
#ifndef _HOSTED_GIVEN_H
#define _HOSTED_GIVEN_H

#include <linux/atomic.h>
#include <linux/types.h>
#include <linux/xarray.h>

struct given {
	/* What all of them come to. The host still says that this much is free. */
	atomic64_t bytes;
	/* Those of each file, by its number. */
	struct xarray files;
};

void given_begin(struct given *given);
void given_end(struct given *given);
/* The pages `first` to `last` of the file `ino` are given room, those that have some already once. */
int given_add(struct given *given, unsigned long ino, unsigned long first, unsigned long last);
/* They are on the host's volume now, or the file let go of them. Those that were not given are left out. */
void given_gone(struct given *given, unsigned long ino, unsigned long first, unsigned long last);
/* Nobody uses the file any more, and with `removed` it is no file any more either. */
void given_leave(struct given *given, unsigned long ino, bool removed);

#endif

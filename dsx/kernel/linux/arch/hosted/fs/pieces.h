/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * A file of the host whose pages the kernel uses as they are in the host's cache, shown a piece at
 * a time (pieces.c).
 */
#ifndef _HOSTED_PIECES_H
#define _HOSTED_PIECES_H

#include <linux/mutex.h>
#include <linux/types.h>
#include <linux/xarray.h>

struct pieces {
	/* The host's number for the open file, and how many whole pages of it there are to show. */
	unsigned long open;
	unsigned long pages;
	/* The place of each piece that is shown, by the piece's number in the file. */
	struct xarray shown;
	struct mutex showing;
	/* What the kernel's log calls the file. */
	const char *name;
	/* What the file holds comes to the host's disk a piece at a time, once it is asked for. */
	bool come;
};

void pieces_start(struct pieces *pieces, unsigned long open, unsigned long pages,
		  const char *name);

/*
 * Where page `page` of the file is, shown now if it was not, and how many pages from it on lie
 * together there, or an error. May wait.
 */
long pieces_access(struct pieces *pieces, pgoff_t page, void **address, unsigned long *pfn);

/*
 * Has the `length` bytes from byte `at` of the file be there, of a file whose pieces come, and waits for them
 * without a lock that others need for other pieces. An error when they do not come, or when the task is to
 * end. Nothing of such a file is read or shown before.
 */
int pieces_ready(struct pieces *pieces, u64 at, u64 length);

/* Shows nothing of the file any more. Nobody has a page of it by then. */
void pieces_end(struct pieces *pieces);

#endif

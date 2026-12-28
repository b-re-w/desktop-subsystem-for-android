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
	/* The place of each piece that is shown and whether it is to go, by the piece's number in the file. */
	struct xarray shown;
	struct mutex showing;
	/* What the kernel's log calls the file. */
	const char *name;
	/* What the file holds comes to the host's disk a piece at a time, once it is asked for. */
	bool come;
	/* Its number among those that come, and the day of the marks of what was used (file_used). */
	u32 id;
	u32 day;
	/* The host was told of a use, and not that a program ended since. */
	bool untold;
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

/*
 * What the file holds comes a piece at a time from now on. An error when there is no memory for that.
 */
int pieces_come(struct pieces *pieces);

/*
 * What is read between these is there from the last pieces_ready() on: no piece goes meanwhile that was there
 * then. pieces_use() says whether the bytes are there, as pieces_ready(), and does not wait: -EAGAIN when it would.
 */
int pieces_use(struct pieces *pieces, u64 at, u64 length);
void pieces_use_end(struct pieces *pieces);

/* Shows nothing of the file any more. Nobody has a page of it by then. */
void pieces_end(struct pieces *pieces);

/*
 * For the test (pieces_test.c), in a kernel with CONFIG_HOSTED_TEST_MEMORY: called by who looked whether a piece is
 * shown, before it does anything with that.
 */
extern void (*hosted_pieces_looked)(struct pieces *pieces, unsigned long number);

#endif

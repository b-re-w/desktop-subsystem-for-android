/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * A disk of dm-verity, whose pages may be used where they are (checked.c).
 */
#ifndef _HOSTED_CHECKED_H
#define _HOSTED_CHECKED_H

#include <linux/blk_types.h>
#include <linux/kconfig.h>
#include <linux/types.h>

struct checked;

#if IS_BUILTIN(CONFIG_DM_VERITY)

/*
 * The checks of the disk `bdev` when it is one of dm-verity, with the disk that has its pages, in
 * the same order from its first, in `behind`. NULL when it is another disk, or an error with why
 * in `why`.
 */
struct checked *checked_open(struct block_device *bdev, struct block_device **behind,
			     const char **why);

/*
 * Checks the `count` pages from page `page` of the disk, which are at `address`, or are zeros that
 * nothing holds with that NULL, unless they were before. Returns how many of them from the first on are right, or an error when the first is not:
 * the disk has been told of it then, as of any read that finds one.
 */
long checked_pages(struct checked *checked, pgoff_t page, void *address, long count);

void checked_close(struct checked *checked);

#else

/* A kernel without dm-verity has no such disk. */
static inline struct checked *checked_open(struct block_device *bdev,
					   struct block_device **behind, const char **why)
{
	return NULL;
}

static inline long checked_pages(struct checked *checked, pgoff_t page, void *address, long count)
{
	return count;
}

static inline void checked_close(struct checked *checked)
{
}

#endif

#endif

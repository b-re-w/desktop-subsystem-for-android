/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * dm-bow under an ext4: it keeps what the disk was from when it is told to until it is told that the
 * changes stay (bow.c).
 */
#ifndef _HOSTED_BOW_H
#define _HOSTED_BOW_H

#include <linux/errno.h>

struct block_device;

/* What dm-bow says it does, as its own `state` has it. */
#define BOW_TRIM	0	/* it learns what is free, and keeps nothing yet */
#define BOW_CHECKPOINT	1	/* what a block was is kept before it changes */
#define BOW_COMMITTED	2	/* what the disk is now stays */

#ifdef CONFIG_DM_BOW
/* What the dm-bow that is the disk `bdev` does, or -ENODEV when `bdev` is none. */
int hosted_bow_state(struct block_device *bdev);
/* What is under the dm-bow that is the disk `bdev`, byte for byte, or `bdev` when it is none. */
struct block_device *hosted_bow_under(struct block_device *bdev);
#else
static inline int hosted_bow_state(struct block_device *bdev)
{
	return -ENODEV;
}

static inline struct block_device *hosted_bow_under(struct block_device *bdev)
{
	return bdev;
}
#endif

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The disk of the guest's data, and its ext4, as large as the volume of the host they are on.
 */
#ifndef _HOSTED_GROW_H
#define _HOSTED_GROW_H

#include <linux/types.h>

struct block_device;
struct inode;
struct super_block;

/*
 * Has the disk under `bdev`, whose last part `bdev` is, be the whole MiBs of `bytes` long when it is
 * shorter, as the host makes it, and `bdev` with it (disk.c). Returns 1 when it grew, 0 when it need not, or an error: -ENODEV for a
 * disk whose command line does not say that it grows.
 */
int hosted_disk_grow(struct block_device *bdev, u64 bytes);

/*
 * Has the disk of the ext4 `sb` grow to `bytes`, the host's volume, and the ext4 to its disk
 * (grow.c). An ext4 that is smaller than its disk was made so, and the guest grows it itself soon
 * after it is first mounted: with `full` it has no room left, and grows whether its disk did or
 * not. Returns 1 when the ext4 grew, 0 when it need not, or an error. Runs with the kernel's own
 * rights, so from its workqueues only, one at a time for each ext4.
 */
#ifdef CONFIG_HOSTED_DISK
int hosted_ext4_grow(struct super_block *sb, u64 bytes, bool full);
/*
 * How many of the `length` bytes from `pos` of the ext4's file `inode` are in blocks that the file
 * does not have yet, in whole blocks.
 */
u64 hosted_ext4_lacks(struct inode *inode, loff_t pos, loff_t length);
#else
static inline int hosted_ext4_grow(struct super_block *sb, u64 bytes, bool full)
{
	return 0;
}

static inline u64 hosted_ext4_lacks(struct inode *inode, loff_t pos, loff_t length)
{
	return length;
}
#endif

#endif

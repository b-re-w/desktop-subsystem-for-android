/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The disk of the guest's data, and its ext4, as large as the volume of the host they are on.
 */
#ifndef _HOSTED_GROW_H
#define _HOSTED_GROW_H

#include <linux/err.h>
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
/*
 * Finds the first part from `at` up to `end` that the ext4's file `inode` has no blocks for: from `at`, which
 * is moved there, up to `past`, in whole blocks. False when it has blocks for all of it.
 */
bool hosted_ext4_lacking(struct inode *inode, loff_t *at, loff_t end, loff_t *past);
/* As hosted_ext4_lacking(), but the first part that it has blocks for. */
bool hosted_ext4_having(struct inode *inode, loff_t *at, loff_t end, loff_t *past);
/*
 * The ext4's file `inode`, which has no blocks and whose lock is held, is `size` bytes long, more than before.
 * Unlike a truncate() it leaves the file's times: whoever wrote the bytes set them then.
 */
int hosted_ext4_lengthen(struct inode *inode, loff_t size);
/* What the ext4 `sb` was told so far is on its disk when this returns 0. */
int hosted_ext4_commit(struct super_block *sb);
/* The inode of the ext4 `sb` with the number `ino`, which iput() ends: -ESTALE when no file has it. */
struct inode *hosted_ext4_file(struct super_block *sb, unsigned long ino);
/* Calls `each` with each name in the ext4's `folder`, which nobody changes meanwhile, until one fails. */
int hosted_ext4_names(struct inode *folder, int (*each)(void *of, const char *name, unsigned int length),
		      void *of);
/* How many bytes of its room the ext4 `sb` keeps for the system, as its statfs has it. */
u64 hosted_ext4_keeps(struct super_block *sb);
/* Whether who runs now may have what the ext4 `sb` keeps for the system, by the ext4's own rule. */
bool hosted_ext4_gives_all(struct super_block *sb);
#else
static inline int hosted_ext4_grow(struct super_block *sb, u64 bytes, bool full)
{
	return 0;
}

static inline u64 hosted_ext4_lacks(struct inode *inode, loff_t pos, loff_t length)
{
	return length;
}

static inline bool hosted_ext4_lacking(struct inode *inode, loff_t *at, loff_t end, loff_t *past)
{
	*past = end;
	return *at < end;
}

static inline bool hosted_ext4_having(struct inode *inode, loff_t *at, loff_t end, loff_t *past)
{
	return false;
}

static inline int hosted_ext4_lengthen(struct inode *inode, loff_t size)
{
	return -EOPNOTSUPP;
}

static inline int hosted_ext4_commit(struct super_block *sb)
{
	return 0;
}

static inline struct inode *hosted_ext4_file(struct super_block *sb, unsigned long ino)
{
	return ERR_PTR(-ESTALE);
}

static inline int hosted_ext4_names(struct inode *folder,
				    int (*each)(void *of, const char *name, unsigned int length),
				    void *of)
{
	return 0;
}

static inline u64 hosted_ext4_keeps(struct super_block *sb)
{
	return 0;
}

static inline bool hosted_ext4_gives_all(struct super_block *sb)
{
	return true;
}
#endif

#endif

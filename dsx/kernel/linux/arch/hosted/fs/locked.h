/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What is let go of as a key of fscrypt is removed (locked.c).
 */
#ifndef _HOSTED_LOCKED_H
#define _HOSTED_LOCKED_H

#include <linux/mutex.h>
#include <linux/types.h>

struct file;
struct fscrypt_master_key;
struct inode;
struct super_block;

struct locked {
	/* One removal at a time. */
	struct mutex one;
	/* The key that is about to go: what is unlocked with it is not kept. */
	struct fscrypt_master_key *leaving;
	/* The inode over the ext4's `lower`, held, or NULL. */
	struct inode *(*over)(struct super_block *sb, struct inode *lower);
};

static inline void locked_begin(struct locked *locked,
				struct inode *(*over)(struct super_block *sb, struct inode *lower))
{
	mutex_init(&locked->one);
	locked->leaving = NULL;
	locked->over = over;
}

/* Whether nothing over the ext4's `lower` is kept once nobody uses it: its key is gone, or goes now. */
bool locked_drops(const struct locked *locked, const struct inode *lower);

/*
 * Has the ext4 remove the key that `arg` of a program names, with `cmd` on its open file `lower`, and what
 * `sb`, the file system over it, has of the files and folders that were unlocked with it. Those that somebody
 * uses stay, and the program is told so, as an ext4 alone does.
 */
long locked_remove(struct locked *locked, struct super_block *sb, struct file *lower, unsigned int cmd,
		   unsigned long arg);

#endif

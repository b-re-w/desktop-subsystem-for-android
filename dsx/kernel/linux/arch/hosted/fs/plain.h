/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * hosted_data with `plain`: what files hold is in the host's files as it is (plain.c).
 */
#ifndef _HOSTED_PLAIN_H
#define _HOSTED_PLAIN_H

#include <linux/fs.h>
#include <linux/xattr.h>

struct data_fs;

/*
 * What ext4 says of the room that a file's host file has, when that is not all of the file and no more:
 * an attribute nobody else may use, of one byte. A file without it needs no look at the host to say it.
 */
#define PLAIN_PLACE	XATTR_TRUSTED_PREFIX "dsx.room"
/* It may have holes. */
#define PLAIN_HOLES	1
/* It is longer than the file: a program had room kept past the end. */
#define PLAIN_PAST	2

/* Makes the new `inode`, of ext4's file at `lower`, a regular file here. */
int plain_inode(struct inode *inode, struct dentry *lower);
void plain_inode_once(struct inode *inode);
void plain_inode_begin(struct inode *inode);
/* Nobody has `inode` any more: the host lets go of its pages. */
void plain_inode_end(struct inode *inode);
bool plain_file(struct file *file);

/* The file ends at `new` from now on. `by` is ext4's file that it is asked through, or NULL. */
int plain_resize(struct inode *inode, loff_t new, struct file *by);
/* How many blocks of 512 bytes the file has, of which ext4 has `lower` for itself. */
blkcnt_t plain_blocks(struct inode *inode, blkcnt_t lower);

/*
 * Has the host know which pages programs wrote in their memory, which it does once they have them no
 * more. With `wait` it waits for whoever holds a page, and fails with -EINTR when the task is to end first.
 */
int plain_settle(struct inode *inode, bool wait);
/* The same for every such file of `fs`, with what was written of it and its length on the disk. */
int plain_sync(struct data_fs *fs);

#endif

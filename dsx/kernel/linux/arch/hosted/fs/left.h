/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What a crash leaves undone of the host's files of /data, by the ext4's own record (left.c).
 */
#ifndef _HOSTED_LEFT_H
#define _HOSTED_LEFT_H

struct inode;

/*
 * The ext4's file `inode`, whose length is about to be cut, is on the ext4's list of what a crash
 * leaves undone from the cut on, until hosted_ext4_cut_end() has been called as often: the host's file
 * is cut by then.
 */
void hosted_ext4_cut_begin(struct inode *inode);
void hosted_ext4_cut_end(struct inode *inode);

/*
 * Gives back at once what quotas count of the blocks of the ext4's file `inode`, which has no name any
 * more and is held only until its host file is empty.
 */
void hosted_ext4_let_go(struct inode *inode);

/*
 * The ext4 that is being mounted has the regular file `inode` on its list of what a crash left undone:
 * the host's file is emptied, or cut at the file's end, before the ext4 forgets it (data.c).
 */
void hosted_data_left(struct inode *inode);

#endif

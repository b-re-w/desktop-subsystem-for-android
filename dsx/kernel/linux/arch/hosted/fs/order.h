/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What the host's files hold is on the host's disk before the ext4's disk points at it (order.c).
 */
#ifndef _HOSTED_ORDER_H
#define _HOSTED_ORDER_H

struct inode;
struct order;
struct super_block;

/*
 * Has `sync` called with `of` and the number of a file for each that order_before() is told of. NULL for an
 * ext4 without a journal, whose changes have no order, or an error.
 */
struct order *order_begin(struct super_block *sb, int (*sync)(void *of, unsigned long ino), void *of);
/* What was told so far is done before this returns. The ext4 is still there. */
void order_end(struct order *order);

/*
 * The host was given what the ext4's file `inode` holds. What the ext4 is told from here on is on its disk
 * only once the host's disk has that: the thread that writes the ext4's journal waits for it, and who
 * calls this does not.
 */
int order_before(struct order *order, struct inode *inode);

#endif

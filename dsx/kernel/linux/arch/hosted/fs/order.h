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
 * Has `sync` called with `of` and the number of a file for each that order_before() is told of. And `down` each
 * time the ext4's disk has another transaction, by the thread that writes the journal, which it must not have
 * wait. NULL for an ext4 without a journal, whose changes have no order, or an error.
 */
struct order *order_begin(struct super_block *sb, int (*sync)(void *of, unsigned long ino),
			  void (*down)(void *of), void *of);
/* What was told so far is done before this returns, and `down` is called no more. The ext4 is still there. */
void order_end(struct order *order);

/*
 * The host was given what the ext4's file `inode` holds. What the ext4 is told from here on is on its disk
 * only once the host's disk has that: the thread that writes the ext4's journal waits for it, and who
 * calls this does not.
 */
int order_before(struct order *order, struct inode *inode);

/* The transaction with the last change of the ext4's inode `inode`, for order_has(). */
unsigned int order_last(struct inode *inode);
/*
 * Whether the ext4's disk has all up to the transaction `change`: 1, or 0 when it is still to come, and `down`
 * is called after this says something else. -EIO when the journal ended with an error: what the disk has is not
 * known then, and nothing else comes.
 */
int order_has(struct order *order, unsigned int change);

#endif

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The order in which the host's disk gets a file of /data and the ext4's own disk what is said of it.
 *
 * An ext4 that holds its files' bytes writes them before the journal has the change that points at them.
 * The journal has a list of files for that with each transaction, and waits for their pages before it
 * writes the end of the transaction. So nobody who changes a file waits, and no crash leaves a length or a
 * name with nothing behind it. Here those bytes are in a file of the host's, of which the ext4 knows nothing.
 * So one entry of ours is on that list, which stands for all files of the host's that a transaction is to
 * come after. When the journal waits for it, the host is asked to have each of them on its disk.
 *
 * The number of a file is all that is kept. It is asked for once for each transaction, however often the file
 * was told of. One that is told of while the transaction before is written may be asked for with that one:
 * what it holds was the host's already.
 *
 * The other way round, the host's file lets go of what a file held only once the ext4's disk has that the file
 * let go of it (data.c). ext4 waits so with the blocks of its own files, which the journal tells it of as it
 * is done with a transaction. It tells us with it. So nothing asks for a transaction to end, and no clock of
 * ours runs.
 */

#include <linux/err.h>
#include <linux/fs.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/xarray.h>

#include <../fs/ext4/ext4.h>
#include <../fs/ext4/ext4_jbd2.h>

#include "order.h"

struct order {
	/* One of `orders`. */
	struct list_head node;
	journal_t *journal;
	/* What is on the journal's list. It has the root's inode, which is there as long as the ext4. */
	struct jbd2_inode entry;
	struct super_block *sb;
	/* The files, by their number. */
	struct xarray files;
	int (*sync)(void *of, unsigned long ino);
	void (*down)(void *of);
	void *of;
};

/* All that began and did not end, for the journals' threads. */
static LIST_HEAD(orders);
static DEFINE_SPINLOCK(orders_lock);

/* What ext4 does for its own files, the same function for every ext4. */
static int (*finish_own)(struct jbd2_inode *entry);
static void (*commit_own)(journal_t *journal, transaction_t *transaction);

/* The journal waits for `entry`, with no lock held, before it writes the end of a transaction. */
static int order_finish(struct jbd2_inode *entry)
{
	struct order *order;
	unsigned long ino;
	void *file;
	int err = 0;

	if (entry == EXT4_I(entry->i_vfs_inode)->jinode)
		return finish_own(entry);
	order = container_of(entry, struct order, entry);
	xa_for_each(&order->files, ino, file) {
		int one;

		/* First, so that one that is told of from here on is asked for again. */
		xa_erase(&order->files, ino);
		one = order->sync(order->of, ino);
		if (one)
			pr_err_ratelimited("hosted_data: the host's disk may not have what the file %lu holds, which the ext4 has from now on: %d\n",
					   ino, one);
		err = err ?: one;
	}
	return err;
}

/* The disk has `transaction`, and the journal's number of the last one it has says so already. */
static void order_down(journal_t *journal, transaction_t *transaction)
{
	struct order *order;

	commit_own(journal, transaction);
	spin_lock(&orders_lock);
	list_for_each_entry(order, &orders, node)
		if (order->journal == journal)
			order->down(order->of);
	spin_unlock(&orders_lock);
}

struct order *order_begin(struct super_block *sb, int (*sync)(void *of, unsigned long ino),
			  void (*down)(void *of), void *of)
{
	journal_t *journal = EXT4_SB(sb)->s_journal;
	struct order *order;

	if (!journal)
		return NULL;
	order = kzalloc(sizeof(*order), GFP_KERNEL);
	if (!order)
		return ERR_PTR(-ENOMEM);
	jbd2_journal_init_jbd_inode(&order->entry, d_inode(sb->s_root));
	order->sb = sb;
	order->journal = journal;
	xa_init(&order->files);
	order->sync = sync;
	order->down = down;
	order->of = of;
	spin_lock(&orders_lock);
	list_add_tail(&order->node, &orders);
	spin_unlock(&orders_lock);
	if (journal->j_finish_inode_data_buffers != order_finish) {
		finish_own = journal->j_finish_inode_data_buffers;
		/* The journal's thread may be at work, and finds the one above when it finds this. */
		smp_store_release(&journal->j_finish_inode_data_buffers, order_finish);
	}
	if (journal->j_commit_callback != order_down) {
		commit_own = journal->j_commit_callback;
		smp_store_release(&journal->j_commit_callback, order_down);
	}
	return order;
}

void order_end(struct order *order)
{
	journal_t *journal;

	if (IS_ERR_OR_NULL(order))
		return;
	journal = order->journal;
	/* On an error the journal writes nothing any more. */
	if (!xa_empty(&order->files))
		ext4_journal_force_commit(journal);
	spin_lock(&orders_lock);
	list_del(&order->node);
	spin_unlock(&orders_lock);
	jbd2_journal_release_jbd_inode(journal, &order->entry);
	xa_destroy(&order->files);
	kfree(order);
}

int order_before(struct order *order, struct inode *inode)
{
	handle_t *handle;
	int err;

	sb_start_intwrite(order->sb);
	handle = ext4_journal_start(inode, EXT4_HT_INODE, 1);
	err = PTR_ERR_OR_ZERO(handle);
	if (!err) {
		xa_store(&order->files, inode->i_ino, xa_mk_value(1), GFP_NOFS | __GFP_NOFAIL);
		err = jbd2_journal_inode_ranged_wait(handle, &order->entry, 0, 1);
		/* A fast commit would leave out what is on the list. */
		ext4_fc_mark_ineligible(order->sb, EXT4_FC_REASON_INODE_JOURNAL_DATA, handle);
		ext4_journal_stop(handle);
	}
	sb_end_intwrite(order->sb);
	return err;
}

unsigned int order_last(struct inode *inode)
{
	return EXT4_I(inode)->i_sync_tid;
}

int order_has(struct order *order, unsigned int change)
{
	journal_t *journal = order->journal;
	int has;

	/* A transaction that failed has its number said as well, after the journal is marked. */
	read_lock(&journal->j_state_lock);
	has = journal->j_flags & JBD2_ABORT ? -EIO : tid_geq(journal->j_commit_sequence, change);
	read_unlock(&journal->j_state_lock);
	return has;
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a crash leaves undone of the host's files of /data.
 *
 * The host file of a removed file is emptied only once the removal is on ext4's disk, and that of a
 * file that was cut is cut only once the new length is there (data.c). A crash between the two would
 * leave the host file as it was, and nothing would tell of it: ext4 has no such file any more. But ext4
 * keeps a list on its disk of the files it is not done with, those that have no name but are still in
 * use, and those that are being cut, and goes through it when it is mounted after a crash. It is
 * written in the same transaction as the removal or the cut. So a file stays on that list until its
 * host file is done with too:
 *
 *  - A removed file is on the list from its removal until ext4's inode goes. data.c holds the inode
 *    until the host file is empty.
 *  - A file that is cut would leave the list as soon as ext4 has let go of its blocks. Here it stays
 *    until data.c says that its host file is cut.
 *  - When ext4 takes a file from the list as it is mounted, the host file is emptied or cut first. A
 *    crash meanwhile leaves the file on the list.
 *
 * So a mount after a crash looks at the files on the list and at no others.
 */

#include <linux/err.h>
#include <linux/fs.h>
#include <linux/mutex.h>
#include <linux/quotaops.h>
#include <linux/xarray.h>

#include <../fs/ext4/ext4.h>
#include <../fs/ext4/ext4_jbd2.h>

#include "left.h"

/* The files whose host file is still to be cut, by the address of ext4's inode: how many times. */
static DEFINE_XARRAY(cuts);
/* Held while a number of them changes. */
static DEFINE_MUTEX(cuts_lock);

struct inode *__real_ext4_orphan_get(struct super_block *sb, unsigned long ino);
struct inode *__wrap_ext4_orphan_get(struct super_block *sb, unsigned long ino);
struct inode *__wrap_ext4_orphan_get(struct super_block *sb, unsigned long ino)
{
	struct inode *inode = __real_ext4_orphan_get(sb, ino);

	if (!IS_ERR(inode) && S_ISREG(inode->i_mode))
		hosted_data_left(inode);
	return inode;
}

int __real_ext4_orphan_del(handle_t *handle, struct inode *inode);
int __wrap_ext4_orphan_del(handle_t *handle, struct inode *inode);
int __wrap_ext4_orphan_del(handle_t *handle, struct inode *inode)
{
	/* One without a name leaves the list with its inode, which data.c holds as long. */
	if (inode->i_nlink && !xa_empty(&cuts) && xa_load(&cuts, (unsigned long)inode))
		return 0;
	return __real_ext4_orphan_del(handle, inode);
}

/* How many cuts of `inode` wait after `more` are added. */
static unsigned long cuts_change(struct inode *inode, int more)
{
	unsigned long index = (unsigned long)inode, count;
	void *entry;

	mutex_lock(&cuts_lock);
	entry = xa_load(&cuts, index);
	count = (entry ? xa_to_value(entry) : 0) + more;
	if (count)
		xa_store(&cuts, index, xa_mk_value(count), GFP_NOFS | __GFP_NOFAIL);
	else
		xa_erase(&cuts, index);
	mutex_unlock(&cuts_lock);
	return count;
}

void hosted_ext4_cut_begin(struct inode *inode)
{
	cuts_change(inode, 1);
}

void hosted_ext4_cut_end(struct inode *inode)
{
	struct super_block *sb = inode->i_sb;
	handle_t *handle;

	/* ext4 changes the list for a file with its lock held: a cut that follows adds it again. */
	inode_lock(inode);
	sb_start_intwrite(sb);
	if (!cuts_change(inode, -1) && inode->i_nlink && ext4_inode_orphan_tracked(inode)) {
		/* The file, and the one before it on the list or the superblock. */
		handle = ext4_journal_start(inode, EXT4_HT_INODE, 3);
		if (IS_ERR(handle)) {
			/* The ext4 has failed: the list on its disk stays as it is. */
			__real_ext4_orphan_del(NULL, inode);
		} else {
			__real_ext4_orphan_del(handle, inode);
			ext4_journal_stop(handle);
		}
	}
	sb_end_intwrite(sb);
	inode_unlock(inode);
}

void hosted_ext4_let_go(struct inode *inode)
{
	struct super_block *sb = inode->i_sb;

	/* What is not let go of here is when the inode goes. */
	if (inode->i_nlink || !inode->i_blocks || !inode_trylock(inode))
		return;
	sb_start_intwrite(sb);
	if (!dquot_initialize(inode)) {
		i_size_write(inode, 0);
		/* It takes the length as its own, and leaves the file on the list. */
		ext4_truncate(inode);
	}
	sb_end_intwrite(sb);
	inode_unlock(inode);
}

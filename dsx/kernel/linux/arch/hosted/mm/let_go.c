// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host says that nobody looks at the guest any more (HOSTED_IRQ_LET_GO), once each time.
 *
 * The free memory goes back then (small.c). A guest whose files are on a disk of this kernel's own,
 * as a Linux distribution's are, has more than that which nothing uses: every page of a file that a
 * program read and is done with. The host cannot take those, and what read them may never run again.
 * So a guest that is started with `hosted_let_go=files` lets go of them as well, as `echo 3 >
 * /proc/sys/vm/drop_caches` does: the pages of files that no program has mapped and the disk has, and
 * the inodes and names that nobody holds. A program that goes on running keeps what it has mapped,
 * and reads other files from the disk again. Pages that were changed and not written yet stay, as
 * nothing is written for this.
 *
 * Android is not started so: its apps' files are the host's to keep, and its own disk is small.
 */

#include <linux/fs.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/pagemap.h>
#include <linux/sched.h>
#include <linux/string.h>
#include <linux/swap.h>
#include <linux/vmstat.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/report.h>

static bool files __read_mostly;

static int __init let_go_ask(char *what)
{
	files = !strcmp(what, "files");
	return files;
}
__setup("hosted_let_go=", let_go_ask);

/* As drop_pagecache_sb(), which only a write to that file reaches. */
static void drop_files(struct super_block *sb, void *unused)
{
	struct inode *inode, *last = NULL;

	spin_lock(&sb->s_inode_list_lock);
	list_for_each_entry(inode, &sb->s_inodes, i_sb_list) {
		spin_lock(&inode->i_lock);
		if ((inode->i_state & (I_FREEING | I_WILL_FREE | I_NEW)) ||
		    (mapping_empty(inode->i_mapping) && !need_resched())) {
			spin_unlock(&inode->i_lock);
			continue;
		}
		__iget(inode);
		spin_unlock(&inode->i_lock);
		spin_unlock(&sb->s_inode_list_lock);

		invalidate_mapping_pages(inode->i_mapping, 0, -1);
		/* The one held keeps the place in the list. */
		iput(last);
		last = inode;

		cond_resched();
		spin_lock(&sb->s_inode_list_lock);
	}
	spin_unlock(&sb->s_inode_list_lock);
	iput(last);
}

static void drop(struct work_struct *work)
{
	/* Pages that were read just now wait on lists of the processors, which hold them. */
	lru_add_drain_all();
	iterate_supers(drop_files, NULL);
	drop_slab();
	/* /proc/vmstat says how often. */
	count_vm_event(DROP_PAGECACHE);
	count_vm_event(DROP_SLAB);
	hosted_small_let_go();
}

static DECLARE_WORK(dropping, drop);

/* Asked again before it began, it makes one pass; while it goes on, one more after it. */
void hosted_let_go_interrupt(void)
{
	if (READ_ONCE(files))
		queue_work(system_unbound_wq, &dropping);
	else
		hosted_small_let_go();
}

#ifdef CONFIG_HOSTED_TEST_MEMORY
bool hosted_let_go_test_files(bool now)
{
	return xchg(&files, now);
}

void hosted_let_go_test_wait(void)
{
	flush_work(&dropping);
}
#endif

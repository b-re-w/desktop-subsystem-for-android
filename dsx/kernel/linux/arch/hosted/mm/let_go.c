// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host says that nobody looks at the guest any more (HOSTED_IRQ_LET_GO), once each time.
 *
 * The free memory goes back then (small.c). A guest whose files are on a disk of this kernel's own,
 * as a Linux distribution's are, has more than that which nothing uses: every page of a file that a
 * program read and is done with. The host cannot take those, and what read them may never run again.
 * It may also run again at once, as each command of a script does, and the disk is read past the
 * host's cache. So a guest that is started with `hosted_let_go=files` lets go of the pages that
 * nothing used since it last did, by the marks that each use of a page leaves for reclaim:
 *
 *   used since	its marks are taken off, and it stays until the next time
 *   not used	it goes, once the disk has it
 *   mapped		it is a running program's, and is left alone with its marks
 *
 * The inodes and names that nobody holds go by the same rule, by their own marks. An inode that has
 * pages stays with them.
 *
 * What the last program read has to go as well, without anybody saying again that nobody looks. The
 * kernel itself says when a disk came to rest: its writeback ends with nothing left to write, which
 * is about half a minute after the last change of a file. The first time that happens after the host's
 * word, there is one more pass. What is still there then is not used by anybody since the host's
 * word. A guest that writes on and on has no such moment; nothing here waits for one, and the host
 * has other occasions to say its word again. When its memory is short, what is left goes at once
 * (shortage.c), since each page that stayed is on the list that goes first.
 *
 * Android is not started so: its apps' files are the host's to keep, and its own disk is small.
 */

#include <linux/backing-dev.h>
#include <linux/dax.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/memcontrol.h>
#include <linux/mm.h>
#include <linux/nodemask.h>
#include <linux/pagemap.h>
#include <linux/pagevec.h>
#include <linux/sched.h>
#include <linux/string.h>
#include <linux/swap.h>
#include <linux/vmstat.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/report.h>

#include "../../../mm/internal.h"

static bool files __read_mostly;
/* The host's word came, and the pass for it did not begin. */
static bool asked;
/* A pass for the host's word is over, and no disk came to rest since. */
static bool once_more;

static int __init let_go_ask(char *what)
{
	files = !strcmp(what, "files");
	return files;
}
__setup("hosted_let_go=", let_go_ask);

/* Whether `folio` was used since this was last asked. The first use marks it, the second more so. */
static bool was_used(struct folio *folio)
{
	bool marked = folio_test_clear_referenced(folio);

	if (!folio_test_active(folio))
		return marked;
	folio_deactivate(folio);
	return true;
}

static void drop_unused(struct address_space *mapping)
{
	struct folio_batch batch;
	pgoff_t next = 0;
	unsigned int at;

	/* What is on its way to the disk can go once it is there. */
	filemap_fdatawait_keep_errors(mapping);
	folio_batch_init(&batch);
	while (filemap_get_folios(mapping, &next, ULONG_MAX, &batch)) {
		for (at = 0; at < folio_batch_count(&batch); at++) {
			struct folio *folio = batch.folios[at];

			/* A file that is only in memory has no other copy. */
			if (folio_mapped(folio) || folio_test_swapbacked(folio))
				continue;
			if (was_used(folio) || !folio_trylock(folio))
				continue;
			/* Nor does one that is held or changed go. */
			if (folio->mapping == mapping)
				mapping_evict_folio(mapping, folio);
			folio_unlock(folio);
		}
		folio_batch_release(&batch);
		cond_resched();
	}
}

/* Goes through the inodes as drop_pagecache_sb() does. */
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

		/* The pages of such a file are the host's (disk.c). */
		if (!dax_mapping(inode->i_mapping))
			drop_unused(inode->i_mapping);
		/* The one held keeps the place in the list. */
		iput(last);
		last = inode;

		cond_resched();
		spin_lock(&sb->s_inode_list_lock);
	}
	spin_unlock(&sb->s_inode_list_lock);
	iput(last);
}

/* Each object is looked at once: one that was used loses its mark, and one without goes. */
static void drop_names(void)
{
	struct mem_cgroup *group;
	int node;

	for_each_online_node(node) {
		group = mem_cgroup_iter(NULL, NULL, NULL);
		do {
			shrink_slab(GFP_KERNEL, node, group, 1);
		} while ((group = mem_cgroup_iter(NULL, group, NULL)));
	}
}

static void drop(struct work_struct *work)
{
	bool by_host = xchg(&asked, false);

	/* Pages that were read just now wait on lists of the processors, which hold them. */
	lru_add_drain_all();
	iterate_supers(drop_files, NULL);
	drop_names();
	/* /proc/vmstat says how often. */
	count_vm_event(DROP_PAGECACHE);
	count_vm_event(DROP_SLAB);
	hosted_small_let_go();
	WRITE_ONCE(once_more, by_host);
}

static DECLARE_WORK(dropping, drop);

/* Asked again before it began, it makes one pass; while it goes on, one more after it. */
void hosted_let_go_interrupt(void)
{
	if (READ_ONCE(files)) {
		WRITE_ONCE(asked, true);
		queue_work(system_unbound_wq, &dropping);
	} else {
		hosted_small_let_go();
	}
}

#ifdef CONFIG_HOSTED_TEST_MEMORY
/* The test says itself when a disk rests: one that does meanwhile would be counted. */
static bool testing;

static bool in_test(void)
{
	return READ_ONCE(testing);
}
#else
static bool in_test(void)
{
	return false;
}
#endif

/* A disk came to rest. */
static void rests(void)
{
	if (READ_ONCE(once_more) && xchg(&once_more, false))
		queue_work(system_unbound_wq, &dropping);
}

/* The writeback of a disk, each time it wakes (--wrap in the Makefile). */
void __real_wb_workfn(struct work_struct *work);
void __wrap_wb_workfn(struct work_struct *work);
void __wrap_wb_workfn(struct work_struct *work)
{
	struct bdi_writeback *wb = container_of(to_delayed_work(work), struct bdi_writeback, dwork);

	__real_wb_workfn(work);
	/* It wakes again by itself while there is something left. */
	if (!bdi_has_dirty_io(wb->bdi) && !in_test())
		rests();
}

#ifdef CONFIG_HOSTED_TEST_MEMORY
bool hosted_let_go_test(bool on, bool now)
{
	WRITE_ONCE(testing, on);
	return xchg(&files, now);
}

void hosted_let_go_test_rests(void)
{
	rests();
}

void hosted_let_go_test_wait(void)
{
	flush_work(&dropping);
}
#endif

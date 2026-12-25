// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr2_the_pages_a_journal_wrote_go_with_its_commit
 *
 * A journal at the start of a disk that is no more than its cache. The pages of the places that a
 * commit wrote go, round the journal's end, and every other stays: those the commit did not write,
 * one that somebody uses, and one that the disk is yet to have.
 */

#include <linux/anon_inodes.h>
#include <linux/blkdev.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/jbd2.h>
#include <linux/pagemap.h>
#include <linux/slab.h>
#include <linux/swap.h>

#include "journal.h"

#define PAGES	16
/* The journal's blocks, each a page: from FIRST up to LAST, which is none of them. */
#define FIRST	1
#define LAST	12
/* What the commit wrote: 9, 10 and 11, then 1 and 2. */
#define FROM	9
#define TO	3
#define USED	10
#define DIRTY	11

static const struct file_operations no_operations;

static int __init journal_test(void)
{
	journal_t *journal = kzalloc(sizeof(*journal), GFP_KERNEL);
	struct block_device *disk = kzalloc(sizeof(*disk), GFP_KERNEL);
	struct file *file = anon_inode_create_getfile("[journal]", &no_operations, NULL, O_RDWR,
						      NULL);
	unsigned long there = 0, stay = 0, gone = 0;
	struct folio *folio, *used = NULL;
	pgoff_t at;

	if (!journal || !disk || IS_ERR(file))
		goto out;
	for (at = 0; at < PAGES; at++) {
		folio = filemap_alloc_folio(GFP_KERNEL, 0);
		if (!folio)
			goto out;
		if (filemap_add_folio(file->f_mapping, folio, at, GFP_KERNEL)) {
			folio_put(folio);
			goto out;
		}
		folio_mark_uptodate(folio);
		if (at == DIRTY)
			folio_mark_dirty(folio);
		folio_unlock(folio);
		if (at == USED)
			used = folio;
		else
			folio_put(folio);
		if (at >= TO && (at < FROM || at >= LAST))
			stay |= BIT(at);
	}
	stay |= BIT(0) | BIT(USED) | BIT(DIRTY);
	disk->bd_mapping = file->f_mapping;
	journal->j_dev = disk;
	journal->j_blocksize = PAGE_SIZE;
	journal->j_first = FIRST;
	journal->j_last = LAST;
	/* Another processor may have the new pages on its list. */
	lru_add_drain_all();
	gone = hosted_journal_rest(journal, FROM, TO);
	for (at = 0; at < PAGES; at++) {
		folio = filemap_get_folio(file->f_mapping, at);
		if (!IS_ERR(folio)) {
			there |= BIT(at);
			folio_put(folio);
		}
	}
out:
	pr_info("hosted_journal: %s: %lu pages went, and of the disk's there are %#lx, where %#lx were to stay\n",
		stay && there == stay && gone == 3 ? "PASSED" : "FAILED", gone, there, stay);
	if (used)
		folio_put(used);
	if (!IS_ERR(file))
		fput(file);
	kfree(disk);
	kfree(journal);
	return 0;
}
late_initcall_sync(journal_test);

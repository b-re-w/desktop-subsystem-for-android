// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a journal wrote of its own is let go of.
 *
 * Each time ext4's journal (jbd2) commits, it writes blocks of its own beside the blocks of the
 * file system: which those are, and that all of them are there. Each goes to the next place of
 * the journal through the cache of the disk. The kernel reads the journal only as it mounts a file
 * system that was not unmounted, so nobody uses these pages again until the journal comes to the
 * same place, and writes them anew. Until then a page stays for each: with a kernel that has all
 * the memory it could want, nothing ever takes them back, and they come to the size of the journal.
 *
 * So each commit that is over takes the pages of its places with it. Nobody waits for that: whoever
 * waited for the commit goes on before it returns.
 */

#include <linux/blkdev.h>
#include <linux/init.h>
#include <linux/jbd2.h>
#include <linux/pagemap.h>
#include <linux/swap.h>

#include "journal.h"

/*
 * How many places before its own a commit looks at once more. A new page waits on a list of the
 * processor that made it, and is held by it: one stays when the journal's thread went on on another.
 */
#define AGAIN	64UL

unsigned long hosted_journal_rest(journal_t *journal, unsigned long from, unsigned long to)
{
	struct address_space *disk = journal->j_dev->bd_mapping;
	unsigned int per_page = PAGE_SHIFT - ilog2(journal->j_blocksize);
	unsigned long gone = 0;

	/* A page that came just now may wait on this processor's list for a place among the others. */
	lru_add_drain();
	while (from != to && !is_journal_aborted(journal)) {
		unsigned long long block;

		if (jbd2_journal_bmap(journal, from, &block))
			break;
		/* One that is still used stays, as does one whose disk is yet to have it. */
		gone += invalidate_mapping_pages(disk, block >> per_page, block >> per_page);
		if (++from == journal->j_last)
			from = journal->j_first;
	}
	return gone;
}

/* The journal's own thread commits, or whoever unmounts the file system (--wrap in the Makefile). */
void __real_jbd2_journal_commit_transaction(journal_t *journal);
void __wrap_jbd2_journal_commit_transaction(journal_t *journal);
void __wrap_jbd2_journal_commit_transaction(journal_t *journal)
{
	/* Nobody else moves it: one commit goes on at a time. */
	unsigned long from = READ_ONCE(journal->j_head);
	unsigned long before = min(from - journal->j_first, AGAIN);

	__real_jbd2_journal_commit_transaction(journal);
	hosted_journal_rest(journal, from - before, READ_ONCE(journal->j_head));
}

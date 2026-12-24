// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr2_the_kernel_drops_files_nobody_used_lately_when_the_hosts_memory_is_short
 *
 * A file of the test's own has pages in memory that were read once, and as many that were used
 * again. When the host says that its memory began to be short, most of the first go and most of the
 * second stay, a page that was changed stays, and the free memory goes back in the round that
 * follows at once.
 *
 * nfr2_a_guest_nobody_looks_at_drops_the_files_nothing_used_since
 *
 * Then the host says that nobody looks. A guest that keeps files keeps them. One that was started to
 * let go of them keeps those that were used since the last time, however often that is, and what was
 * used by the last word goes when a disk comes to rest after it, once. The changed page stays, and
 * so does one that somebody holds.
 */

#include <linux/anon_inodes.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/irqflags.h>
#include <linux/pagemap.h>
#include <linux/sizes.h>
#include <linux/swap.h>

#include <asm/host.h>
#include <asm/report.h>

/* Of each kind. */
#define PAGES	((unsigned long)(SZ_8M >> PAGE_SHIFT))
/* The page that was changed: one of those read once. */
#define CHANGED	(PAGES / 2)
/* What a command reads of it: the first pages. */
#define USED	(PAGES / 4)

static const struct file_operations no_operations;

/* As a read of page `at` leaves it. */
static bool __init read_one(struct address_space *mapping, pgoff_t at)
{
	struct folio *folio = filemap_alloc_folio(GFP_KERNEL, 0);

	if (!folio)
		return false;
	if (filemap_add_folio(mapping, folio, at, GFP_KERNEL)) {
		folio_put(folio);
		return false;
	}
	folio_zero_range(folio, 0, PAGE_SIZE);
	folio_mark_uptodate(folio);
	if (at == CHANGED)
		folio_set_dirty(folio);
	folio_unlock(folio);
	folio_put(folio);
	return true;
}

/* As two more uses of it do. */
static void __init use_again(struct address_space *mapping, pgoff_t at)
{
	struct folio *folio = filemap_get_folio(mapping, at);

	if (IS_ERR(folio))
		return;
	folio_mark_accessed(folio);
	folio_mark_accessed(folio);
	folio_put(folio);
}

static unsigned long __init there(struct address_space *mapping, pgoff_t from, unsigned long count)
{
	unsigned long found = 0;
	struct folio *folio;
	pgoff_t at;

	for (at = from; at < from + count; at++) {
		folio = filemap_get_folio(mapping, at);
		if (IS_ERR(folio))
			continue;
		found++;
		folio_put(folio);
	}
	return found;
}

/* As when the host says that nobody looks: with interrupts off. How many pages are there then. */
static unsigned long __init nobody_looks(struct address_space *mapping)
{
	local_irq_disable();
	hosted_let_go_interrupt();
	local_irq_enable();
	hosted_let_go_test_wait();
	return there(mapping, 0, 2 * PAGES);
}

static unsigned long __init disk_rests(struct address_space *mapping)
{
	hosted_let_go_test_rests();
	hosted_let_go_test_wait();
	return there(mapping, 0, 2 * PAGES);
}

static void __init use(struct address_space *mapping, unsigned long count)
{
	pgoff_t at;

	for (at = 0; at < count; at++)
		read_one(mapping, at);
	for (at = 0; at < count; at++) {
		struct folio *folio = filemap_get_folio(mapping, at);

		if (IS_ERR(folio))
			continue;
		folio_mark_accessed(folio);
		folio_put(folio);
	}
}

static void __init let_go_test(struct address_space *mapping)
{
	unsigned long had, kept, first, again, rested, later, last, passes, told;
	bool files = hosted_let_go_test(true, false), changed;
	struct folio *held;

	/* What a command reads: some pages that were there and some that were not. */
	use(mapping, USED);
	had = there(mapping, 0, 2 * PAGES);
	kept = nobody_looks(mapping);

	hosted_let_go_test(true, true);
	hosted_report_round_now();
	passes = hosted_small_passes();
	nobody_looks(mapping);
	first = there(mapping, 0, USED);
	/* The same command again and again finds its pages, and nothing else is left. */
	use(mapping, USED);
	again = nobody_looks(mapping);
	/* Then nobody does anything, and a disk comes to rest, for the first time and once more. */
	use(mapping, USED / 2);
	held = filemap_get_folio(mapping, USED - 1);
	rested = disk_rests(mapping);
	later = disk_rests(mapping);
	last = nobody_looks(mapping);
	changed = there(mapping, CHANGED, 1);
	hosted_let_go_test(false, files);
	hosted_report_round_now();
	told = hosted_small_passes();
	/* The changed page is among all but the first count. */
	pr_info("hosted_let_go: %s: of %lu pages %lu stayed as the host said that nobody looks; where files go too, all %lu of %lu that were used stayed, %lu when they were used again, %lu once a disk rested with half used, %lu as it rested again, and %lu at the last word, the changed one %s (passes %lu, then %lu)\n",
		!IS_ERR(held) && had > USED && kept == had && first == USED && again == USED + 1 &&
				rested == USED / 2 + 2 && later == rested && last == 2 &&
				changed && told > passes ?
			"PASSED" : "FAILED",
		had, kept, first, USED, again, rested, later, last, changed ? "too" : "not",
		passes, told);
	if (!IS_ERR(held))
		folio_put(held);
}

static int __init shortage_test(void)
{
	unsigned long passes, once, again, had, changed, told, read = 0;
	struct address_space *mapping;
	struct inode *inode;
	struct file *file;
	pgoff_t at;

	file = anon_inode_create_getfile("hosted_shortage", &no_operations, NULL, O_RDWR, NULL);
	if (IS_ERR(file))
		return PTR_ERR(file);
	/* An inode like those of files on a disk: its file system knows it. */
	inode = new_inode(file_inode(file)->i_sb);
	fput(file);
	if (!inode)
		return -ENOMEM;
	mapping = inode->i_mapping;
	for (at = 0; at < 2 * PAGES; at++)
		read += read_one(mapping, at);
	lru_add_drain_all();
	for (at = PAGES; at < 2 * PAGES; at++)
		use_again(mapping, at);
	lru_add_drain_all();
	/* Whatever asked for a pass until now has had it. */
	hosted_report_round_now();
	passes = hosted_small_passes();
	had = there(mapping, 0, 2 * PAGES);

	/* As when the host says so: with interrupts off. */
	local_irq_disable();
	hosted_shortage();
	local_irq_enable();
	hosted_shortage_test_wait();

	once = there(mapping, 0, PAGES);
	again = there(mapping, PAGES, PAGES);
	changed = there(mapping, CHANGED, 1);
	/* The round comes by itself. This waits for its end. */
	hosted_report_round_now();
	told = hosted_small_passes();
	pr_info("hosted_shortage: %s: of %lu pages of a file, half of them used again, %lu that were read once stayed and %lu of the others, the changed one %s (passes %lu, then %lu)\n",
		read == 2 * PAGES && had == read && once <= PAGES / 4 && again >= PAGES / 4 * 3 &&
				changed && told > passes ?
			"PASSED" : "FAILED",
		had, once, again, changed ? "too" : "not", passes, told);

	let_go_test(mapping);
	iput(inode);
	return 0;
}
late_initcall_sync(shortage_test);

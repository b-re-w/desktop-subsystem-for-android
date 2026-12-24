// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr2_the_kernel_drops_files_nobody_used_lately_when_the_hosts_memory_is_short
 *
 * A file of the test's own has pages in memory that were read once, and as many that were used
 * again. When the host says that its memory began to be short, most of the first go and most of the
 * second stay, a page that was changed stays, and the free memory goes back in the round that
 * follows at once.
 *
 * nfr2_a_guest_nobody_looks_at_drops_every_file_nothing_uses
 *
 * Then the host says that nobody looks. A guest that keeps files keeps them. One that was started to
 * let go of them has none of these pages left, but the changed one and one that somebody holds.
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

static int __init shortage_test(void)
{
	unsigned long passes, once, again, had, changed, told, kept, left, read = 0;
	struct address_space *mapping;
	struct folio *held;
	struct inode *inode;
	struct file *file;
	pgoff_t at;
	bool files;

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

	files = hosted_let_go_test_files(false);
	local_irq_disable();
	hosted_let_go_interrupt();
	local_irq_enable();
	hosted_let_go_test_wait();
	kept = there(mapping, 0, 2 * PAGES);
	/* Whatever of the second half there is. */
	held = NULL;
	for (at = PAGES; at < 2 * PAGES; at++) {
		held = filemap_get_folio(mapping, at);
		if (!IS_ERR(held))
			break;
	}
	hosted_let_go_test_files(true);
	hosted_report_round_now();
	passes = hosted_small_passes();
	local_irq_disable();
	hosted_let_go_interrupt();
	local_irq_enable();
	hosted_let_go_test_wait();
	hosted_let_go_test_files(files);
	left = there(mapping, 0, 2 * PAGES);
	changed = there(mapping, CHANGED, 1);
	hosted_report_round_now();
	told = hosted_small_passes();
	pr_info("hosted_let_go: %s: of %lu pages %lu stayed as the host said that nobody looks, and %lu where files go too, the changed one %s (passes %lu, then %lu)\n",
		!IS_ERR_OR_NULL(held) && kept == once + again && left == 2 && changed &&
				told > passes ?
			"PASSED" : "FAILED",
		once + again, kept, left, changed ? "too" : "not", passes, told);
	if (!IS_ERR_OR_NULL(held))
		folio_put(held);
	iput(inode);
	return 0;
}
late_initcall_sync(shortage_test);

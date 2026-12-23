// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The kernel has all its memory from the start, and the records of a free block of it go back
 * to the host: the host takes them, and an allocation then finds records that say the pages
 * are new, whatever the host left in them. The tables the kernel makes once for all its memory
 * do not grow with it past a few MiB.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/memblock.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/records.h>

static int __init records_test(void)
{
	unsigned int order = MAX_PAGE_ORDER;
	unsigned long count = 1UL << order;
	/* All but the record page the first record is in. */
	unsigned long wanted = ((count * sizeof(struct page)) >> PAGE_SHIFT) - 1;
	long given;
	unsigned long wrong = 0, there, i;
	unsigned long all = PFN_DOWN(hosted_host->memory_size);
	struct page *page;
	bool failed = false;

	/* Every page of the memory is the kernel's, none to be taken up later. */
	if (max_pfn != all || NODE_DATA(0)->node_spanned_pages < all)
		failed = true;

	/*
	 * The records that are there are the first section's, and of the rest those in use: a small
	 * part, and not one for each page.
	 */
	there = hosted_records_there();
	if (hosted_host->memory_ready &&
	    there > (PAGES_PER_SECTION + all / 4) * sizeof(struct page) / PAGE_SIZE)
		failed = true;

	/* A block with no use, as a free one is: its pages are not compound, its records free. */
	page = alloc_pages(GFP_KERNEL | __GFP_NOWARN, order);
	if (!page) {
		pr_info("hosted_memory: FAILED: no block of %lu pages\n", count);
		return 0;
	}
	given = hosted_records_give_back(page, order);
	if (given != wanted)
		failed = true;
	hosted_records_commit(page_to_pfn(page), count);
	/* What the host may have left in them: zeros. */
	memset(page + 1, 0, (count - 1) * sizeof(struct page));
	hosted_records_ready(page, order);
	for (i = 1; i < count; i++)
		if (atomic_read(&page[i]._mapcount) != -1 || page_ref_count(page + i) ||
		    page[i].flags.f || page[i].mapping)
			wrong++;
	if (wrong)
		failed = true;
	__free_pages(page, order);
	if (!hosted_tables_size || hosted_tables_size > 8 * SZ_1M)
		failed = true;
	pr_info("hosted_memory: %s: %lu of %lu pages at the start, %lu record pages there, %ld of %lu given back, %lu records wrong, %lu bytes of tables\n",
		failed ? "FAILED" : "PASSED", max_pfn, all, there, given, wanted, wrong,
		hosted_tables_size);
	return 0;
}
late_initcall(records_test);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The kernel has all its memory from the start, and the records of a free block of it go back
 * to the host: the host takes their memory, no walk of memory is let into them, who looks at them
 * all the same finds no page it can use, and an allocation then finds records that say the pages
 * are new, whatever the host left in them. The tables the kernel makes once for all its memory do
 * not grow with it past a few MiB.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/memblock.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/records.h>

/*
 * Looks at every record of every page block that a walk of memory is let into, as the kernel's own
 * walks do, and says how many blocks were kept from it. A record that is not there ends the kernel.
 */
static unsigned long __init walk(void)
{
	unsigned long pfn, at, kept = 0;
	struct page *page;

	for (pfn = 0; pfn < max_pfn; pfn += pageblock_nr_pages) {
		page = pfn_to_online_page(pfn);
		if (!page) {
			kept++;
			continue;
		}
		for (at = 0; at < pageblock_nr_pages; at++)
			(void)READ_ONCE(page[at].page_type);
	}
	return kept;
}

/* How many page blocks of the 2^`order` pages at `page` a walk of memory is let into. */
static unsigned long __init open_blocks(struct page *page, unsigned int order)
{
	unsigned long at, open = 0;

	for (at = 0; at < 1UL << order; at += pageblock_nr_pages)
		if (pfn_to_online_page(page_to_pfn(page) + at))
			open++;
	return open;
}

static int __init records_test(void)
{
	unsigned int order = MAX_PAGE_ORDER;
	unsigned long count = 1UL << order;
	/* All but the record page the first record is in. */
	unsigned long wanted = ((count * sizeof(struct page)) >> PAGE_SHIFT) - 1;
	long given;
	unsigned long wrong = 0, there, kept, i;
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
	if (open_blocks(page, order) != count / pageblock_nr_pages)
		failed = true;
	given = hosted_records_give_back(page, order);
	if (given != wanted || open_blocks(page, order))
		failed = true;
	/* They can still be read, and are of no page that anyone could use. */
	for (i = 1; i < count; i++)
		if (PageBuddy(page + i) || PageLRU(page + i) || PageReserved(page + i) ||
		    PageCompound(page + i) || page_ref_count(page + i))
			wrong++;
	/* What the host may have left in them: zeros. */
	memset(page + 1, 0, (count - 1) * sizeof(struct page));
	hosted_records_ready(page, order);
	if (open_blocks(page, order) != count / pageblock_nr_pages)
		failed = true;
	for (i = 1; i < count; i++)
		if (atomic_read(&page[i]._mapcount) != -1 || page_ref_count(page + i) ||
		    page[i].flags.f || page[i].mapping)
			wrong++;
	if (wrong)
		failed = true;
	__free_pages(page, order);
	/* Most of the memory was never used, and a walk is kept from its records. */
	kept = walk();
	if (kept < max_pfn / pageblock_nr_pages / 2)
		failed = true;
	if (!hosted_tables_size || hosted_tables_size > 8 * SZ_1M)
		failed = true;
	pr_info("hosted_memory: %s: %lu of %lu pages at the start, %lu record pages there, %ld of %lu given back, %lu records wrong, %lu page blocks not walked, %lu bytes of tables\n",
		failed ? "FAILED" : "PASSED", max_pfn, all, there, given, wanted, wrong,
		kept, hosted_tables_size);
	return 0;
}
late_initcall(records_test);

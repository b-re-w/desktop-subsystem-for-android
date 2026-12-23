// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The records of free pages hold no memory.
 *
 * The kernel keeps a record (struct page) of every page of its memory, used or not. All of its
 * memory is there from the start, so for memory it never uses the records would be most of what
 * it holds: 128 MiB for 8 GiB. But the record of a page inside a free block says nothing the
 * block's first record does not: the allocator reads only that one until it splits the block,
 * and writes each record it then needs. So when a free block goes back to the host, the pages
 * of records that only describe its other pages go back with it. The kernel uses them where it
 * maps them (vmemmap), so that is where the host is told of them (kernel_free): a host may keep
 * a page's memory for as long as any address that touched it has it.
 *
 * A record page that came back from the host holds either what it held or zeros. A zero record
 * is a free page's record in every field but one: its map count reads 0 where a free page's
 * reads -1. Nothing reads that before the page is allocated, so the allocation sets it. The
 * checks that do read it on the way (debugging, poisoning, clearing at alloc or free) keep
 * the records instead.
 */

#include <linux/atomic.h>
#include <linux/mm.h>
#include <linux/mm_types.h>
#include <linux/vmalloc.h>

#include <asm/host.h>
#include <asm/records.h>

/* Whether something reads a record of a page that is free or being allocated in full. */
static bool records_are_read(void)
{
	return IS_ENABLED(CONFIG_DEBUG_VM) || want_init_on_free() || want_init_on_alloc(0) ||
	       page_poisoning_enabled_static() || debug_pagealloc_enabled_static();
}

/* Gives back the record pages from `start` to `end`, whole pages, which no one uses. */
static unsigned long give_back(unsigned long start, unsigned long end)
{
	unsigned long given = 0;
	unsigned long from = start;
	unsigned long run = 0;
	unsigned long pages = 0;
	unsigned long address;

	for (address = start; address < end; address += PAGE_SIZE) {
		unsigned long at = vmalloc_to_pfn((void *)address) << PAGE_SHIFT;

		if (pages && run + (pages << PAGE_SHIFT) == at) {
			pages++;
			continue;
		}
		if (pages && hosted_host->kernel_free(from, pages, run))
			given += pages;
		from = address;
		run = at;
		pages = 1;
	}
	if (pages && hosted_host->kernel_free(from, pages, run))
		given += pages;
	return given;
}

/*
 * Gives back the pages of the records of the free block of 2^`order` pages at `page`, all but
 * the one its first record is in, and says how many went. Whoever calls this has the block to
 * itself: it is off the allocator's lists, and nothing writes its records meanwhile.
 */
unsigned long hosted_records_give_back(struct page *page, unsigned int order)
{
	unsigned long start = PAGE_ALIGN((unsigned long)(page + 1));
	unsigned long end = (unsigned long)(page + (1UL << order)) & PAGE_MASK;

	if (records_are_read() || start >= end)
		return 0;
	return give_back(start, end);
}

/* Has the records of the 2^`order` pages at `page` say what a newly allocated page's do. */
void hosted_records_ready(struct page *page, unsigned int order)
{
	unsigned long count = 1UL << order;
	unsigned long i;

	for (i = 0; i < count; i++)
		if (!data_race(page[i].page_type))
			atomic_set(&page[i]._mapcount, -1);
}

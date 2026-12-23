// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The records of free pages hold no memory.
 *
 * The kernel keeps a record (struct page) of every page of its memory, used or not. All of its
 * memory is there from the start, so for memory it never uses the records would be most of what
 * it holds: 128 MiB for 8 GiB. But the record of a page inside a free block says nothing the
 * block's first record does not: the allocator reads only that one until it splits the block,
 * and writes each record it then needs.
 *
 * So the records are not in the kernel's memory, which would need records again. They are at
 * addresses of their own (vmemmap) that the host puts memory behind as the kernel asks
 * (kernel_commit), a page of records at a time, and that take nothing before:
 *
 * - At the start only the first section's are written, those of memory that is in use, and the
 *   first of each free block.
 * - When the allocator splits a block, it is about to write the first record of the other half.
 * - An allocation has the records of all its pages there.
 * - When a free block goes back to the host, the pages of records that only describe its other
 *   pages go back with it (kernel_free).
 *
 * A host that has all of it there from the start (memory_ready is NULL) is only told of the last.
 *
 * A record page that is new, or came back from the host, holds either what it held or zeros. A
 * zero record is a free page's record in every field but one: its map count reads 0 where a free
 * page's reads -1. Nothing reads that before the page is allocated, so the allocation sets it. The
 * checks that do read it on the way (debugging, poisoning, clearing at alloc or free) keep
 * the records instead.
 *
 * Some of the kernel looks at records of pages that are not its own: what holds a page only by
 * RCU, so records go back a grace period after their pages were taken off the allocator's lists,
 * and compaction, which walks memory in order. A walk is told that a block whose first record is
 * not there is no memory it can use, which is so: the block is inside a larger free one.
 */

#include <linux/atomic.h>
#include <linux/bitmap.h>
#include <linux/memblock.h>
#include <linux/memory_hotplug.h>
#include <linux/mm.h>
#include <linux/mm_types.h>
#include <linux/mmzone.h>
#include <linux/page-isolation.h>
#include <linux/pageblock-flags.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/spinlock.h>

#include <linux/compaction.h>

#include <asm/host.h>
#include <asm/records.h>

#include "../../../mm/internal.h"

/* A bit for each page of records of the kernel's own memory that is there, or NULL: all are. */
static unsigned long *there __ro_after_init;
/* The pages that `there` speaks of the records of. */
static unsigned long covered __ro_after_init;

/* Walks of memory in order that go on in tasks with little stack left. */
static DEFINE_SPINLOCK(walks_lock);
static unsigned int walks;

/* Whether something reads a record of a page that is free or being allocated in full. */
static bool records_are_read(void)
{
	return IS_ENABLED(CONFIG_DEBUG_VM) || want_init_on_free() || want_init_on_alloc(0) ||
	       page_poisoning_enabled_static() || debug_pagealloc_enabled_static();
}

/* The page of records, counted from the first, that the record of page `pfn` begins in. */
static unsigned long page_of(unsigned long pfn)
{
	return (pfn * sizeof(struct page)) >> PAGE_SHIFT;
}

static unsigned long address_of(unsigned long index)
{
	return (unsigned long)vmemmap + (index << PAGE_SHIFT);
}

/* Has the records of `count` pages from page `pfn` be there before they are used. */
void hosted_records_commit(unsigned long pfn, unsigned long count)
{
	unsigned long at, end, from;

	if (!there || pfn >= covered)
		return;
	at = page_of(pfn);
	end = page_of(min(pfn + count, covered) - 1) + 1;
	while (at < end) {
		if (test_bit_acquire(at, there)) {
			at++;
			continue;
		}
		for (from = at; at < end && !test_bit(at, there); at++)
			;
		/* A host that has no more to give refuses the kernel's touch, which ends it. */
		if (!hosted_host->kernel_commit(address_of(from), (at - from) << PAGE_SHIFT))
			continue;
		smp_mb__before_atomic();
		for (; from < at; from++)
			set_bit(from, there);
	}
}

/* How many pages of records are there. */
unsigned long hosted_records_there(void)
{
	return there ? bitmap_weight(there, page_of(covered)) : page_of(covered);
}

/*
 * The addresses for the records are the host's from here on, and the first section's records are
 * there: the kernel writes those as it starts, and nobody else's (DEFERRED_STRUCT_PAGE_INIT).
 */
int __init hosted_records_start(unsigned long pages)
{
	unsigned long start = (unsigned long)vmemmap;
	unsigned int order;

	covered = ALIGN(pages, PAGES_PER_SECTION);
	if (!hosted_host->kernel_own(start, VMALLOC_START - start))
		return -ENOMEM;
	if (!hosted_host->memory_ready)
		return 0;
	there = memblock_alloc(BITS_TO_LONGS(page_of(covered)) * sizeof(long), SMP_CACHE_BYTES);
	if (!there)
		return -ENOMEM;
	hosted_records_commit(0, PAGES_PER_SECTION);
	/* Freeing the last pages looks for free ones after them to join. */
	for (order = 0; order < MAX_PAGE_ORDER; order++)
		hosted_records_commit(ALIGN(pages, 1UL << order), 1);
	return 0;
}

/* The records from `start` to `end`, of memory that comes later, are all used at once. */
int hosted_records_later(unsigned long start, unsigned long end)
{
	if (start < (unsigned long)(vmemmap + covered))
		return 0;
	return hosted_host->kernel_commit(start, end - start) ? 0 : -ENOMEM;
}

/* The pages of the records of the 2^`order` pages at `page` that hold no other's, nor the first. */
static bool inside(struct page *page, unsigned int order, unsigned long *from, unsigned long *end)
{
	*from = PAGE_ALIGN((unsigned long)(page + 1));
	*end = (unsigned long)(page + (1UL << order)) & PAGE_MASK;
	return !records_are_read() && *from < *end;
}

/*
 * Whether hosted_records_give_back() would take something that others may still look at, as
 * the block was free a moment ago: the caller then lets a grace period pass first.
 */
bool hosted_records_settle(struct page *page, unsigned int order)
{
	unsigned long from, end, at;

	if (!there || !inside(page, order, &from, &end))
		return false;
	at = (from - (unsigned long)vmemmap) >> PAGE_SHIFT;
	end = (end - (unsigned long)vmemmap) >> PAGE_SHIFT;
	return find_next_bit(there, end, at) < end;
}

/*
 * Gives back the pages of the records of the free block of 2^`order` pages at `page`, all but
 * the one its first record is in, and says how many went, or -EBUSY while memory is walked.
 * Whoever calls this has the block to itself: it is off the allocator's lists, and nothing
 * writes its records meanwhile.
 */
long hosted_records_give_back(struct page *page, unsigned int order)
{
	unsigned long from, end, at, stop;
	long given = 0;

	if (!inside(page, order, &from, &end))
		return 0;
	if (!there) {
		if (!hosted_host->kernel_free(from, end - from))
			return 0;
		return (end - from) >> PAGE_SHIFT;
	}
	at = (from - (unsigned long)vmemmap) >> PAGE_SHIFT;
	end = (end - (unsigned long)vmemmap) >> PAGE_SHIFT;
	spin_lock(&walks_lock);
	if (walks) {
		spin_unlock(&walks_lock);
		return -EBUSY;
	}
	for (at = find_next_bit(there, end, at); at < end; at = find_next_bit(there, end, stop)) {
		stop = find_next_zero_bit(there, end, at);
		for (from = at; from < stop; from++)
			clear_bit(from, there);
		smp_mb__after_atomic();
		if (hosted_host->kernel_free(address_of(at), (stop - at) << PAGE_SHIFT))
			given += stop - at;
	}
	spin_unlock(&walks_lock);
	return given;
}

/*
 * Compaction for an allocation walks memory on the stack of whoever allocates, so no record goes
 * while it does: the host would report a look at one there, which needs more stack than may be
 * left. Compaction on a thread of its own has the room.
 */
enum compact_result __real_try_to_compact_pages(gfp_t gfp, unsigned int order,
						unsigned int alloc_flags,
						const struct alloc_context *ac,
						enum compact_priority prio, struct page **capture);
enum compact_result __wrap_try_to_compact_pages(gfp_t gfp, unsigned int order,
						unsigned int alloc_flags,
						const struct alloc_context *ac,
						enum compact_priority prio, struct page **capture);
enum compact_result __wrap_try_to_compact_pages(gfp_t gfp, unsigned int order,
						unsigned int alloc_flags,
						const struct alloc_context *ac,
						enum compact_priority prio, struct page **capture)
{
	enum compact_result result;

	spin_lock(&walks_lock);
	walks++;
	spin_unlock(&walks_lock);
	result = __real_try_to_compact_pages(gfp, order, alloc_flags, ac, prio, capture);
	spin_lock(&walks_lock);
	walks--;
	spin_unlock(&walks_lock);
	return result;
}

/*
 * Every walk of memory asks for the first page of a block this way before it looks at the rest
 * of it. When its record is not there, the page is inside a larger free block. Otherwise the
 * walk goes through the block by its records, which are all there then.
 */
struct page *__real_pfn_to_online_page(unsigned long pfn);
struct page *__wrap_pfn_to_online_page(unsigned long pfn);
struct page *__wrap_pfn_to_online_page(unsigned long pfn)
{
	if (there && pfn < covered) {
		if (!test_bit_acquire(page_of(pfn), there))
			return NULL;
		hosted_records_commit(pageblock_start_pfn(pfn), pageblock_nr_pages);
	}
	return __real_pfn_to_online_page(pfn);
}

/*
 * The allocator asks this of each half it is about to put back as it splits a block, before it
 * writes the half's first record (debug_guardpage_enabled(), which memblock_free_all() below turns
 * on). It never leaves a half out here, which is what the question is for.
 */
bool __wrap___set_page_guard(struct zone *zone, struct page *page, unsigned int order);
bool __wrap___set_page_guard(struct zone *zone, struct page *page, unsigned int order)
{
	hosted_records_commit(page_to_pfn(page), 1);
	return false;
}

/* The records of memory that is in use as the kernel starts are written now. */
void __real_reserve_bootmem_region(phys_addr_t start, phys_addr_t end, int nid);
void __wrap_reserve_bootmem_region(phys_addr_t start, phys_addr_t end, int nid);
void __init __wrap_reserve_bootmem_region(phys_addr_t start, phys_addr_t end, int nid)
{
	if (start < end)
		hosted_records_commit(PFN_DOWN(start), PFN_UP(end) - PFN_DOWN(start));
	__real_reserve_bootmem_region(start, end, nid);
}

/*
 * A free block becomes the allocator's as the kernel starts. The kernel would write the records
 * of all its pages first. Past the first section only its first record is written: the rest
 * are zeros, as those of a block that went back to the host are.
 */
void __real_memblock_free_pages(struct page *page, unsigned long pfn, unsigned int order);
void __wrap_memblock_free_pages(struct page *page, unsigned long pfn, unsigned int order);
void __init __wrap_memblock_free_pages(struct page *page, unsigned long pfn, unsigned int order)
{
	int nid = early_pfn_to_nid(pfn);
	unsigned long count = 1UL << order;
	unsigned long flags, at;
	unsigned int above;
	struct zone *zone;

	if (pfn < NODE_DATA(nid)->first_deferred_pfn) {
		__real_memblock_free_pages(page, pfn, order);
		return;
	}
	if (records_are_read()) {
		hosted_records_commit(pfn, count);
		for (at = 0; at < count; at++)
			init_deferred_page(pfn + at, nid);
		__free_pages_core(page, order, MEMINIT_EARLY);
		return;
	}
	hosted_records_commit(pfn, 1);
	/* The allocator looks whether the block's neighbours are free too, which may come later. */
	for (above = order; above < MAX_PAGE_ORDER; above++)
		hosted_records_commit(ALIGN_DOWN(pfn, 1UL << above) ^ (1UL << above), 1);
	init_deferred_page(pfn, nid);
	set_page_count(page, 0);
	for (at = pageblock_nr_pages; at < count; at += pageblock_nr_pages)
		init_pageblock_migratetype(page + at, MIGRATE_MOVABLE, false);
	zone = page_zone(page);
	atomic_long_add(count, &zone->managed_pages);
	spin_lock_irqsave(&zone->lock, flags);
	__putback_isolated_page(page, order, get_pageblock_migratetype(page));
	spin_unlock_irqrestore(&zone->lock, flags);
}

void __real_memblock_free_all(void);
void __wrap_memblock_free_all(void);
void __init __wrap_memblock_free_all(void)
{
	pg_data_t *node;

	if (there)
		static_branch_enable(&_debug_guardpage_enabled);
	__real_memblock_free_all();
	/* All of memory is the allocator's now: no section is left for later. */
	for_each_online_pgdat(node)
		node->first_deferred_pfn = ULONG_MAX;
}

/*
 * Walks always ask, also when every block's first record was there as the kernel started, which
 * would have it take the memory for one run whose records can all be read.
 */
static int __init walks_ask(void)
{
	struct zone *zone;

	for_each_populated_zone(zone) {
		if (there)
			clear_zone_contiguous(zone);
	}
	return 0;
}
late_initcall(walks_ask);

/* Has the records of the 2^`order` pages at `page` say what a newly allocated page's do. */
void hosted_records_ready(struct page *page, unsigned int order)
{
	unsigned long count = 1UL << order;
	unsigned long i;

	hosted_records_commit(page_to_pfn(page), count);
	for (i = 0; i < count; i++)
		if (!data_race(page[i].page_type))
			atomic_set(&page[i]._mapcount, -1);
}

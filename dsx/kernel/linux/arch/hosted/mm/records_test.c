// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The kernel has all its memory from the start, and the records of a free block of it go back
 * to the host: the host takes their memory, no walk of memory is let into them, who looks at them
 * all the same finds no page it can use, and an allocation then finds records that say the pages
 * are new, whatever the host left in them. The tables the kernel makes once for all its memory do
 * not grow with it past 2 MiB, nor with the number of processors. The entries of who has a page,
 * which the host keeps, come with the first page of a process and go with the free block.
 *
 * While every processor takes and frees blocks of every size and type, the records of each block
 * of the largest size are all there, unless it is one free block, and a free block can be taken off
 * the allocator's lists and put back, which looks at every record of it.
 */

#include <linux/completion.h>
#include <linux/cpumask.h>
#include <linux/delay.h>
#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/memblock.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/pageblock-flags.h>
#include <linux/prandom.h>
#include <linux/rcupdate.h>
#include <linux/scatterlist.h>
#include <linux/sched.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/own.h>
#include <asm/records.h>

#include "../../../mm/internal.h"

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

/*
 * Takes halves of blocks of the largest size, past the first section, and says how many blocks were
 * without records after any of them: the other half of a block that was just split is free, and
 * nobody used it.
 */
static unsigned long __init split_some(void)
{
	struct page *halves[16];
	unsigned long missing = 0;
	unsigned int i;

	/* Without memory of the host behind them: these pages are never touched. */
	current->thread.leaves_page = true;
	for (i = 0; i < ARRAY_SIZE(halves); i++) {
		halves[i] = alloc_pages(GFP_KERNEL | __GFP_NOWARN, MAX_PAGE_ORDER - 1);
		missing = max(missing, hosted_records_test_missing());
	}
	current->thread.leaves_page = false;
	for (i = 0; i < ARRAY_SIZE(halves); i++)
		if (halves[i])
			__free_pages(halves[i], MAX_PAGE_ORDER - 1);
	return missing;
}

/*
 * Takes the first free block of each size from a page block up to `largest`, and of each type, off
 * the allocator's lists and puts it back, as reporting and compaction do.
 */
static void __init isolate_some(unsigned int largest)
{
	unsigned long flags;
	unsigned int order, mt;
	struct zone *zone;
	struct page *page;

	for_each_populated_zone(zone) {
		for (order = pageblock_order; order <= largest; order++) {
			for (mt = 0; mt < MIGRATE_PCPTYPES; mt++) {
				spin_lock_irqsave(&zone->lock, flags);
				page = list_first_entry_or_null(&zone->free_area[order].free_list[mt],
								struct page, buddy_list);
				if (page && __isolate_free_page(page, order))
					__putback_isolated_page(page, order,
								get_pageblock_migratetype(page));
				spin_unlock_irqrestore(&zone->lock, flags);
			}
		}
	}
}

static atomic_t at_work = ATOMIC_INIT(0);

/* Takes and frees blocks up to a page block, of every type, in no order. */
static int take_and_free(void *seed)
{
	static const gfp_t kinds[] = {
		GFP_KERNEL,
		GFP_KERNEL | __GFP_RECLAIMABLE,
		GFP_HIGHUSER_MOVABLE,
		/* Has a page block kept for blocks like it. */
		GFP_ATOMIC,
	};
	struct { struct page *page; unsigned int order; } taken[64] = {};
	struct rnd_state state;
	unsigned int i, at;
	gfp_t gfp;

	prandom_seed_state(&state, (unsigned long)seed);
	current->thread.leaves_page = true;
	for (i = 0; i < 20000; i++) {
		at = prandom_u32_state(&state) % ARRAY_SIZE(taken);
		if (taken[at].page) {
			__free_pages(taken[at].page, taken[at].order);
			taken[at].page = NULL;
		} else {
			gfp = kinds[prandom_u32_state(&state) % ARRAY_SIZE(kinds)];
			taken[at].order = prandom_u32_state(&state) % (pageblock_order + 1);
			taken[at].page = alloc_pages(gfp | __GFP_NOWARN | __GFP_NORETRY,
						     taken[at].order);
		}
		cond_resched();
	}
	for (at = 0; at < ARRAY_SIZE(taken); at++)
		if (taken[at].page)
			__free_pages(taken[at].page, taken[at].order);
	current->thread.leaves_page = false;
	atomic_dec(&at_work);
	return 0;
}

/* Every processor uses memory at once. The most blocks that were without records meanwhile. */
static unsigned long __init use_at_once(void)
{
	unsigned long missing = 0;
	struct task_struct *task;
	unsigned int cpu;

	isolate_some(MAX_PAGE_ORDER);
	for_each_online_cpu(cpu) {
		task = kthread_create_on_cpu(take_and_free, (void *)(cpu + 1UL), cpu,
					     "hosted_memory/%u");
		if (IS_ERR(task))
			continue;
		atomic_inc(&at_work);
		wake_up_process(task);
	}
	while (atomic_read(&at_work)) {
		isolate_some(MAX_PAGE_ORDER - 1);
		missing = max(missing, hosted_records_test_missing());
		cond_resched();
	}
	return missing;
}

/* No program has run yet, however much memory there is. */
#define MOST_OWNERS	4

/* Who looks at the entry of a page that it does not hold, while the entry's part goes. */
struct looker {
	unsigned long pfn;
	struct completion saw;
	struct completion done;
};

static int look(void *of)
{
	struct looker *looker = of;

	rcu_read_lock();
	complete(&looker->saw);
	/* Long enough for the part to go meanwhile, if nobody waited: this read would then fault. */
	mdelay(50);
	READ_ONCE(hosted_host->page_owners[looker->pfn].space);
	complete(&looker->done);
	rcu_read_unlock();
	return 0;
}

/* Whether the entries of `page`, a block of 2^`order` pages, come and go as they should. */
static bool __init owners_come_and_go(struct page *page, unsigned int order)
{
	struct looker looker = { .pfn = page_to_pfn(page) };
	struct task_struct *task;
	struct scatterlist block;
	unsigned long before = hosted_owners_there(), with;
	bool waited;

	/* A host that keeps every page in the kernel's memory has no entries. */
	if (!hosted_host->page_owners)
		return !before;
	if (!hosted_host->page_owners_ready(page_to_phys(page)))
		return false;
	with = hosted_owners_there();
	init_completion(&looker.saw);
	init_completion(&looker.done);
	task = kthread_run(look, &looker, "hosted-looker");
	if (IS_ERR(task))
		return false;
	wait_for_completion(&looker.saw);
	sg_init_table(&block, 1);
	sg_set_page(&block, page, PAGE_SIZE << order, 0);
	hosted_owners_give_back(&block, 1);
	waited = completion_done(&looker.done);
	wait_for_completion(&looker.done);
	pr_info("hosted_memory: %lu parts of owners, %lu with a page of a process, %lu after, %s who looked\n",
		before, with, hosted_owners_there(), waited ? "waited for" : "did not wait for");
	return waited && before <= MOST_OWNERS && with == before + 1 && hosted_owners_there() == before;
}

static int __init records_test(void)
{
	unsigned int order = MAX_PAGE_ORDER;
	unsigned long count = 1UL << order;
	/* All but the record page the first record is in. */
	unsigned long wanted = ((count * sizeof(struct page)) >> PAGE_SHIFT) - 1;
	long given;
	unsigned long wrong = 0, there, kept, missing, i;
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
	if (!owners_come_and_go(page, order))
		failed = true;
	__free_pages(page, order);
	/* Most of the memory was never used, and a walk is kept from its records. */
	kept = walk();
	if (kept < max_pfn / pageblock_nr_pages / 2)
		failed = true;
	missing = split_some();
	missing = max(missing, use_at_once());
	if (missing)
		failed = true;
	if (!hosted_tables_size || hosted_tables_size > SZ_2M)
		failed = true;
	pr_info("hosted_memory: %s: %lu of %lu pages at the start, %lu record pages there, %ld of %lu given back, %lu records wrong, %lu page blocks not walked, %lu blocks without records, %lu bytes of tables\n",
		failed ? "FAILED" : "PASSED", max_pfn, all, there, given, wanted, wrong,
		kept, missing, hosted_tables_size);
	return 0;
}
late_initcall(records_test);

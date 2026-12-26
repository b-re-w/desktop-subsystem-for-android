// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr2_a_page_the_host_refused_never_leaves_the_allocator
 *
 * The host is made to refuse this task all memory (mm/refused.c). Every function that gives pages
 * out then gives none, of any size, and what it leaves behind is as its caller expects. The
 * allocator does not touch a page that was refused as it zeroes it. Free blocks whose records have
 * no memory are not given out, and come back once the host has some. An allocation that may not
 * fail ends the program that oom_score_adj says is needed least, and gets its page then. Whatever it
 * waits for says when it is done. One that does not end is given up, and the next one ends.
 *
 * A host that has all of the kernel's memory from the start refuses none, and the test says that it
 * was skipped.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/memblock.h>
#include <linux/migrate.h>
#include <linux/mm.h>
#include <linux/mmu_context.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/swap.h>
/* It includes nothing of what it needs. */
#include <linux/compaction.h>
#include <linux/wait.h>

#include <asm/host.h>
#include <asm/records.h>
#include <asm/refused.h>

#include "../../../mm/internal.h"

/* The allocator's own, which lets a refused page out. */
struct page *__real___alloc_frozen_pages_noprof(gfp_t gfp, unsigned int order, int nid,
						nodemask_t *nodemask);

static unsigned int failures __initdata;

static void __init expect(bool fine, const char *what)
{
	if (fine)
		return;
	failures++;
	pr_info("hosted_refused: FAILED: %s\n", what);
}

static struct page *__init raw_pages(gfp_t gfp, unsigned int order)
{
	return __real___alloc_frozen_pages_noprof(gfp, order, numa_node_id(), NULL);
}

static void __init raw_back(struct page *page, unsigned int order)
{
	set_page_private(page, 0);
	free_frozen_pages(page, order);
}

/* No function gives a refused page out. */
static void __init every_way_out(gfp_t gfp)
{
	static const unsigned int orders[] = { 0, 3, 9, MAX_PAGE_ORDER };
	struct page *pages[8] = {};
	struct page *own;
	unsigned int at;

	for (at = 0; at < ARRAY_SIZE(orders); at++) {
		expect(!alloc_pages(gfp, orders[at]), "alloc_pages gave a refused page");
		expect(!alloc_pages(gfp | __GFP_COMP | __GFP_ZERO, orders[at]),
		       "alloc_pages gave a refused compound page");
	}
	expect(!alloc_frozen_pages(gfp, 0), "alloc_frozen_pages gave a refused page");
	expect(!__folio_alloc(gfp, 2, numa_node_id(), NULL), "__folio_alloc gave a refused page");
	expect(!__get_free_pages(gfp, 1), "__get_free_pages gave a refused page");
	expect(!get_zeroed_page(gfp), "get_zeroed_page gave a refused page");
	expect(!alloc_pages_exact(3 * PAGE_SIZE, gfp), "alloc_pages_exact gave a refused page");
	expect(!alloc_pages_exact_nid(numa_node_id(), 3 * PAGE_SIZE, gfp),
	       "alloc_pages_exact_nid gave a refused page");
	expect(!alloc_pages_nolock(0, NUMA_NO_NODE, 0), "alloc_pages_nolock gave a refused page");
#ifdef CONFIG_CONTIG_ALLOC
	expect(!alloc_contig_pages(pageblock_nr_pages, GFP_KERNEL | __GFP_NOWARN, numa_node_id(),
				   NULL),
	       "alloc_contig_pages gave a refused page");
#endif

	expect(!alloc_pages_bulk(gfp, ARRAY_SIZE(pages), pages), "a bulk gave refused pages");
	for (at = 0; at < ARRAY_SIZE(pages); at++)
		expect(!pages[at], "a bulk left a refused page in the array");
	/* The caller's own pages stay where they are. */
	hosted_test_refuse(HOSTED_TEST_GIVES);
	own = alloc_page(GFP_KERNEL);
	hosted_test_refuse(HOSTED_TEST_REFUSES);
	pages[4] = own;
	expect(!alloc_pages_bulk(gfp, ARRAY_SIZE(pages), pages), "a bulk gave some refused pages");
	for (at = 0; at < ARRAY_SIZE(pages); at++)
		expect(pages[at] == (at == 4 ? own : NULL), "a bulk changed what was there");
	if (own)
		__free_page(own);
}

/*
 * The allocator zeroes a page that has no memory without touching it: the host would have put
 * memory there. There is such a page once those that were used before are taken.
 */
static void __init zeroes_without_a_touch(void)
{
	const unsigned long *ready = hosted_host->memory_ready;
	static struct page *taken[128] __initdata;
	unsigned int count, found = 0;
	unsigned long at, part, parts = (PAGE_SIZE << MAX_PAGE_ORDER) >> HOSTED_READY_SHIFT;

	for (count = 0; count < ARRAY_SIZE(taken) && !found; count++) {
		taken[count] = raw_pages(GFP_NOWAIT, MAX_PAGE_ORDER);
		if (!taken[count])
			break;
		at = page_to_phys(taken[count]);
		part = at >> HOSTED_READY_SHIFT;
		if (find_next_bit(ready, part + parts, part) < part + parts)
			continue;
		/* The same block again, as it was the last to be freed. */
		raw_back(taken[count], MAX_PAGE_ORDER);
		taken[count] = raw_pages(GFP_NOWAIT | __GFP_ZERO, MAX_PAGE_ORDER);
		if (!taken[count])
			break;
		if (page_to_phys(taken[count]) != at)
			continue;
		found++;
		expect(page_private(taken[count]) == HOSTED_REFUSED, "a refused page has no mark");
		expect(find_next_bit(ready, part + parts, part) == part + parts,
		       "the allocator touched a page that was refused");
	}
	expect(found, "no block without memory was found");
	while (count--)
		if (taken[count])
			raw_back(taken[count], MAX_PAGE_ORDER);
}

/*
 * Takes some of the largest free blocks off the allocator's lists and puts them back, as those do
 * who tell the host of free memory. The lists are in another order then.
 */
static void __init change_the_order(void)
{
	/* All memory is of this one. No page can be asked: one that nobody used has no record. */
	struct zone *zone = &NODE_DATA(0)->node_zones[ZONE_NORMAL];
	struct page *blocks[4], *page, *next;
	unsigned int count = 0;
	unsigned long flags;

	spin_lock_irqsave(&zone->lock, flags);
	list_for_each_entry_safe(page, next,
				 &zone->free_area[MAX_PAGE_ORDER].free_list[MIGRATE_MOVABLE],
				 buddy_list) {
		if (count == ARRAY_SIZE(blocks) || !__isolate_free_page(page, MAX_PAGE_ORDER))
			break;
		blocks[count++] = page;
	}
	while (count--)
		__putback_isolated_page(blocks[count], MAX_PAGE_ORDER,
					get_pageblock_migratetype(blocks[count]));
	spin_unlock_irqrestore(&zone->lock, flags);
}

/*
 * Blocks without records are not given out, and come back once the host has memory for them. That
 * takes blocks that nobody used yet. The test of reports takes all memory there is, after which each
 * block has its records for good, so this comes before the tests of the last level.
 */
static int __init records_are_refused(void)
{
	struct page *page, *next, *whole;
	unsigned long again;
	LIST_HEAD(pages);

	if (!hosted_host->memory_ready)
		return 0;
	change_the_order();
	/* Whichever block the allocator takes next, its records are there. */
	expect(!hosted_records_test_missing(), "a block on the lists has no records");
	hosted_test_refuse(HOSTED_TEST_REFUSES);
	/* Also once a block was taken as a whole, which no split says. */
	whole = raw_pages(GFP_NOWAIT, MAX_PAGE_ORDER);
	expect(!hosted_records_test_missing(), "a block has no records after one was taken whole");
	/* Until there are none: those that nobody used went away in time, and none of them is taken. */
	while ((page = raw_pages(GFP_NOWAIT, pageblock_order)))
		list_add(&page->lru, &pages);
	expect(hosted_records_test_withheld(), "blocks without records were given out");
	expect(!hosted_records_again(), "blocks came back while the host refused their records");
	expect(!hosted_records_test_missing(), "a block in use has no records");
	hosted_test_refuse(HOSTED_TEST_GIVES);
	again = hosted_records_again();
	expect(!hosted_records_test_withheld(), "blocks stayed away with memory for their records");
	pr_info("hosted_refused: %lu pages came back\n", again);
	list_for_each_entry_safe(page, next, &pages, lru) {
		list_del(&page->lru);
		raw_back(page, pageblock_order);
	}
	if (whole)
		raw_back(whole, MAX_PAGE_ORDER);
	expect(!hosted_records_test_missing(), "a block has no records after the refusal");
	return 0;
}
late_initcall(records_are_refused);

#ifdef CONFIG_MIGRATION
static unsigned int put_back __initdata;

static struct folio *get_refused(struct folio *from, unsigned long private)
{
	struct page *page = __real___alloc_frozen_pages_noprof(GFP_NOWAIT, 0, numa_node_id(), NULL);

	if (!page)
		return NULL;
	set_page_refcounted(page);
	return page_folio(page);
}

static void put_unused(struct folio *folio, unsigned long private)
{
	*(unsigned int *)private += 1;
	folio_put(folio);
}

/* Compaction has pages of its own, and moves nothing into a refused one. */
static void __init nothing_moves_there(void)
{
	struct folio *folio;
	LIST_HEAD(from);
	int left;

	hosted_test_refuse(HOSTED_TEST_GIVES);
	folio = folio_alloc(GFP_HIGHUSER_MOVABLE, 0);
	hosted_test_refuse(HOSTED_TEST_REFUSES);
	if (!folio)
		return;
	folio_add_lru(folio);
	lru_add_drain();
	if (folio_isolate_lru(folio)) {
		list_add(&folio->lru, &from);
		left = migrate_pages(&from, get_refused, put_unused, (unsigned long)&put_back,
				     MIGRATE_ASYNC, MR_COMPACTION, NULL);
		expect(left, "a page moved into a refused one");
		expect(put_back, "a refused page did not go back to compaction");
		if (!list_empty(&from))
			putback_movable_pages(&from);
	} else {
		expect(false, "a page was not taken off its list");
	}
	folio_put(folio);
}
#endif

/* A program as the kernel sees one when it looks for one to end: with memory, and a score. */
struct program {
	int adj;
	pid_t pid;
	bool there;
	/* It does not end when it is told to, but when `let_go` is set. */
	bool stays;
};
static bool let_go;
static DECLARE_WAIT_QUEUE_HEAD(programs_wait);

static int program(void *data)
{
	struct program *it = data;
	struct mm_struct *mm = mm_alloc(), *before;

	if (mm) {
		task_lock(current);
		local_irq_disable();
		before = current->active_mm;
		current->active_mm = mm;
		current->mm = mm;
		if (!IS_ENABLED(CONFIG_ARCH_WANT_IRQS_OFF_ACTIVATE_MM))
			local_irq_enable();
		activate_mm(before, mm);
		if (IS_ENABLED(CONFIG_ARCH_WANT_IRQS_OFF_ACTIVATE_MM))
			local_irq_enable();
		task_unlock(current);
		mmdrop_lazy_tlb(before);
	}
	current->signal->oom_score_adj = it->adj;
	it->pid = task_tgid_nr(current);
	WRITE_ONCE(it->there, true);
	wake_up_all(&programs_wait);
	while (!fatal_signal_pending(current)) {
		set_current_state(TASK_KILLABLE);
		if (!fatal_signal_pending(current))
			schedule();
		__set_current_state(TASK_RUNNING);
	}
	if (it->stays)
		wait_event(programs_wait, READ_ONCE(let_go));
	do_exit(0);
}

/* What may not fail ends the program that is needed least, one at a time, and gets its page. */
static void __init the_least_needed_ends(void)
{
	/* An app in front, one that is cached, and one between the two. */
	static struct program programs[] = { { .adj = 0 }, { .adj = 900 }, { .adj = 200 } };
	static const unsigned int order[] __initconst = { 1, 2, 0 };
	static const gfp_t kinds[] __initconst = {
		GFP_KERNEL, GFP_KERNEL | __GFP_NOFAIL, GFP_NOIO | __GFP_NOFAIL,
	};
	struct page *page;
	unsigned int at;
	pid_t last;
	int before;

	hosted_test_refuse(HOSTED_TEST_GIVES);
	for (at = 0; at < ARRAY_SIZE(programs); at++) {
		if (user_mode_thread(program, &programs[at], CLONE_FS | SIGCHLD) < 0) {
			expect(false, "no program was made");
			return;
		}
		wait_event(programs_wait, READ_ONCE(programs[at].there));
	}
	for (at = 0; at < ARRAY_SIZE(order); at++) {
		before = hosted_test_killed(&last);
		hosted_test_refuse(HOSTED_TEST_UNTIL_KILLED);
		page = alloc_page(kinds[at]);
		hosted_test_refuse(HOSTED_TEST_GIVES);
		expect(page, "an allocation that waits for a program to end found nothing");
		expect(page && page_private(page) != HOSTED_REFUSED, "it got a refused page");
		if (page)
			__free_page(page);
		expect(hosted_test_killed(&last) == before + 1, "not one program was ended");
		expect(last == programs[order[at]].pid, "another program than the least needed ended");
	}
}

/* A program that does not end, as one that needs a lock the allocation holds, is given up. */
static void __init the_next_one_ends(void)
{
	static struct program programs[] = { { .adj = 1000, .stays = true }, { .adj = 900 } };
	int before, overdue;
	struct page *page;
	unsigned int at;
	pid_t last;

	for (at = 0; at < ARRAY_SIZE(programs); at++) {
		if (user_mode_thread(program, &programs[at], CLONE_FS | SIGCHLD) < 0) {
			expect(false, "no program was made");
			return;
		}
		wait_event(programs_wait, READ_ONCE(programs[at].there));
	}
	before = hosted_test_killed(&last);
	overdue = hosted_test_overdue();
	hosted_test_refuse(HOSTED_TEST_UNTIL_SECOND);
	page = alloc_page(GFP_KERNEL);
	hosted_test_refuse(HOSTED_TEST_GIVES);
	expect(page, "an allocation found nothing after a program that did not end");
	if (page)
		__free_page(page);
	expect(hosted_test_killed(&last) == before + 2, "not two programs were ended");
	expect(last == programs[1].pid, "another program than the next one ended");
	/* The reaper says that it took the memory. It gives the program up right after that. */
	expect(hosted_test_overdue() - overdue <= 1, "the allocation looked again and again");
	WRITE_ONCE(let_go, true);
	wake_up_all(&programs_wait);
}

static int __init refused_test(void)
{
	if (!hosted_host->memory_ready) {
		pr_info("hosted_refused: SKIPPED: this host has all memory ready, and refuses none\n");
		return 0;
	}
	hosted_test_refuse(HOSTED_TEST_REFUSES);
	every_way_out(GFP_NOWAIT | __GFP_NOWARN);
	every_way_out(GFP_KERNEL | __GFP_NORETRY | __GFP_NOWARN);
	zeroes_without_a_touch();
#ifdef CONFIG_MIGRATION
	nothing_moves_there();
#endif
	the_least_needed_ends();
	hosted_test_refuse(HOSTED_TEST_GIVES);
	expect(!hosted_test_overdue(), "nothing said that what an allocation waited for was done");
	the_next_one_ends();
	pr_info("hosted_refused: %s: %u of what a refusal must not do happened\n",
		failures ? "FAILED" : "PASSED", failures);
	return 0;
}
late_initcall_sync(refused_test);

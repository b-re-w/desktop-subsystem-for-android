// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_a_piece_with_only_pages_of_processes_is_closed_and_comes_back
 *
 * Pages of processes, none of them in the kernel's memory, lie in pieces that the host has ready, and
 * every other one is freed. After a pass the host has none of those pieces ready. A page that is then
 * brought reads as zeros, and its piece is ready again. A piece with one page of the kernel's among
 * them stays, and so does what is in that page.
 *
 * The host refuses each of the freed pages when it is told of it alone. That ends no pass: the pieces
 * around them are closed all the same.
 *
 * The pages are those of one block of 2 MiB. The allocator gives single pages from the smallest free
 * blocks first, and one below 64 KiB is free only because somebody else has another page of its piece.
 * The tests before this one leave thousands of those, and none of their pieces may go.
 */

#include <linux/gfp.h>
#include <linux/highmem.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/sizes.h>

#include <asm/host.h>
#include <asm/own.h>
#include <asm/refused.h>
#include <asm/report.h>

#define PAGES	((unsigned int)(SZ_2M >> PAGE_SHIFT))
#define WRITTEN	0xa5a5a5a5a5a5a5a5UL

static struct page *own[PAGES] __initdata;

static bool __init ready(void *page)
{
	return test_bit(__pa(page) >> HOSTED_READY_SHIFT, hosted_host->memory_ready);
}

static int __init away_test(void)
{
	unsigned int at, order = HOSTED_READY_SHIFT - PAGE_SHIFT;
	unsigned long kept = 0, were = 0, stay = 0, refused;
	struct page *block;
	struct folio *mixed;
	void *one = NULL;
	bool again = false, beside = false;

	if (!hosted_host->memory_ready || !hosted_host->page_owners) {
		pr_info("hosted_away: PASSED: this host sets nothing aside for pages of processes\n");
		return 0;
	}
	block = alloc_pages(GFP_HIGHUSER_MOVABLE | __GFP_NOWARN, get_order(SZ_2M));
	if (!block) {
		pr_info("hosted_away: FAILED: no block of 2 MiB\n");
		return 0;
	}
	split_page(block, get_order(SZ_2M));
	for (at = 0; at < PAGES; at++) {
		own[at] = block + at;
		hosted_own_test_new(page_address(own[at]));
		/* As if the kernel had used the piece for something else before. */
		hosted_commit(page_to_phys(own[at]), PAGE_SIZE);
	}
	/* One whole piece of pages of a process, but for one that the kernel wrote to. */
	mixed = folio_alloc(GFP_HIGHUSER_MOVABLE, order);
	if (mixed) {
		for (at = 1; at < 1U << order; at++)
			clear_user_highpage(folio_page(mixed, at), 0);
		*(unsigned long *)folio_address(mixed) = WRITTEN;
	}
	for (at = 0; at < PAGES; at++) {
		if (at % 2) {
			__free_page(own[at]);
			own[at] = NULL;
			continue;
		}
		kept++;
		were += hosted_page_elsewhere(page_address(own[at])) && ready(page_address(own[at]));
	}
	hosted_small_test_refuse(block);
	hosted_small_test();
	refused = hosted_small_test_refuse(NULL);
	for (at = 0; at < PAGES; at++) {
		if (!own[at])
			continue;
		if (ready(page_address(own[at])))
			stay++;
		else
			one = page_address(own[at]);
	}
	if (one)
		again = hosted_page_bring(one) && ready(one) && !hosted_page_elsewhere(one) &&
			!memchr_inv(one, 0, PAGE_SIZE);
	if (mixed)
		beside = ready(folio_address(mixed)) &&
			 *(unsigned long *)folio_address(mixed) == WRITTEN;
	/* The kernel may have taken some of the freed pages before the pass. */
	pr_info("hosted_away: %s: of %lu pages of processes %lu had a piece ready, and %lu after the pass (%lu pieces closed, %lu blocks refused; brought again %d, one beside the kernel's page stays %d)\n",
		kept && were == kept && stay * 4 <= kept && refused && again && beside ? "PASSED" : "FAILED",
		kept, were, stay, hosted_away_closed(), refused, again, beside);
	for (at = 0; at < PAGES; at++)
		if (own[at])
			__free_page(own[at]);
	if (mixed)
		folio_put(mixed);
	return 0;
}
late_initcall_sync(away_test);

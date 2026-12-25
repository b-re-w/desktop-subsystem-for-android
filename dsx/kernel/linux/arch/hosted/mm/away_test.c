// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_a_piece_with_only_pages_of_processes_is_closed_and_comes_back
 *
 * Pages of processes, none of them in the kernel's memory, lie in pieces that the host has ready, and
 * every other one is freed. After a pass the host has none of those pieces ready. A page that is then
 * brought reads as zeros, and its piece is ready again. A piece with one page of the kernel's among
 * them stays, and so does what is in that page.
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

static struct folio *own[PAGES] __initdata;

static bool __init ready(void *page)
{
	return test_bit(__pa(page) >> HOSTED_READY_SHIFT, hosted_host->memory_ready);
}

static int __init away_test(void)
{
	unsigned int at, order = HOSTED_READY_SHIFT - PAGE_SHIFT;
	unsigned long kept = 0, were = 0, stay = 0;
	struct vm_area_struct area;
	struct folio *mixed;
	void *one = NULL;
	bool again = false, beside = false;

	if (!hosted_host->memory_ready || !hosted_host->page_owners) {
		pr_info("hosted_away: PASSED: this host sets nothing aside for pages of processes\n");
		return 0;
	}
	vma_init(&area, &init_mm);
	for (at = 0; at < PAGES; at++) {
		own[at] = vma_alloc_zeroed_movable_folio(&area, 0);
		/* As if the kernel had used the piece for something else before. */
		if (own[at])
			hosted_commit(__pa(folio_address(own[at])), PAGE_SIZE);
	}
	/* One whole piece of pages of a process, but for one that the kernel wrote to. */
	mixed = folio_alloc(GFP_HIGHUSER_MOVABLE, order);
	if (mixed) {
		for (at = 1; at < 1U << order; at++)
			clear_user_highpage(folio_page(mixed, at), 0);
		*(unsigned long *)folio_address(mixed) = WRITTEN;
	}
	for (at = 0; at < PAGES; at++) {
		if (own[at] && folio_pfn(own[at]) % 2) {
			folio_put(own[at]);
			own[at] = NULL;
		}
		if (own[at]) {
			kept++;
			were += ready(folio_address(own[at]));
		}
	}
	hosted_small_test();
	for (at = 0; at < PAGES; at++) {
		if (!own[at])
			continue;
		if (ready(folio_address(own[at])))
			stay++;
		else
			one = folio_address(own[at]);
	}
	if (one)
		again = hosted_page_bring(one) && ready(one) && !hosted_page_elsewhere(one) &&
			!memchr_inv(one, 0, PAGE_SIZE);
	if (mixed)
		beside = ready(folio_address(mixed)) &&
			 *(unsigned long *)folio_address(mixed) == WRITTEN;
	/* What else is in the first and the last piece may be the kernel's. */
	pr_info("hosted_away: %s: of %lu pages of processes %lu had a piece ready, and %lu after the pass (%lu pieces closed; brought again %d, one beside the kernel's page stays %d)\n",
		kept && were == kept && stay * 4 <= kept && again && beside ? "PASSED" : "FAILED",
		kept, were, stay, hosted_away_closed(), again, beside);
	for (at = 0; at < PAGES; at++)
		if (own[at])
			folio_put(own[at]);
	if (mixed)
		folio_put(mixed);
	return 0;
}
late_initcall_sync(away_test);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Uses more memory than the kernel starts with, as fast as it can, and gives it back. Every
 * request has to be met, and how much memory the machine has must stay what it was. What is to
 * stay free is an amount that does not grow with the memory.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/sched.h>
#include <linux/sizes.h>

#include <asm/grow.h>

#define ORDER	3
#define SPARE	(SZ_128M >> PAGE_SHIFT)

static int __init grow_test(void)
{
	struct zone *zone = &NODE_DATA(0)->node_zones[ZONE_NORMAL];
	unsigned long first = zone->present_pages, total = totalram_pages();
	unsigned long wanted = (first + (SZ_512M >> PAGE_SHIFT)) >> ORDER;
	unsigned long got, spare, failed = 0;
	struct page *page, *next;
	LIST_HEAD(pages);

	if (total <= first + (SZ_1G >> PAGE_SHIFT)) {
		pr_info("hosted_memory: skipped, the kernel has all its memory at once\n");
		return 0;
	}
	hosted_spare_set(SZ_128M / SZ_1K);
	for (got = 0; got < wanted; got++) {
		page = alloc_pages(GFP_KERNEL | __GFP_NOWARN, ORDER);
		if (!page) {
			failed = 1;
			break;
		}
		list_add(&page->lru, &pages);
		cond_resched();
	}
	list_for_each_entry_safe(page, next, &pages, lru)
		__free_pages(page, ORDER);
	/* What is being added while this looks counts twice for a moment. */
	schedule_timeout_uninterruptible(HZ);
	if (totalram_pages() != total)
		failed = 1;
	/* The kernel keeps a thousandth of its memory free of itself, or a quarter of the least. */
	spare = low_wmark_pages(zone) - min_wmark_pages(zone);
	if (spare < SPARE || spare > SPARE + SPARE / 4)
		failed = 1;
	hosted_spare_set(0);
	pr_info("hosted_memory: %s: got %lu of %lu MiB, %lu MiB at first and %lu MiB now, of %lu MiB before and %lu MiB after, %lu MiB spare\n",
		failed ? "FAILED" : "PASSED", got << ORDER >> 8, wanted << ORDER >> 8, first >> 8,
		zone->present_pages >> 8, total >> 8, totalram_pages() >> 8, spare >> 8);
	return 0;
}
late_initcall(grow_test);

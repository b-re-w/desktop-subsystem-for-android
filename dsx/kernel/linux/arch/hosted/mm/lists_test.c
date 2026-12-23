// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr2_free_pages_the_processors_keep_go_back_to_the_host
 *
 * What the processors kept before the bound was set goes back as it is.
 *
 * Each processor then frees more pages than its list is refilled with at once. They are on the
 * processors' lists then, no more than two refills on each, and gone from them once they are given
 * back.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/workqueue.h>

#include <asm/report.h>

/* More than three refills, which is what each processor frees after the bound is set, take back. */
#define MANY	4096

static bool many __initdata;

/* Leaves pages on the list of the processor it runs on. */
static void __init leave_pages(struct work_struct *work)
{
	struct page *page, *next;
	LIST_HEAD(pages);
	int left = many ? MANY : 1;
	int taken;

	for (taken = 0; taken < left; taken++) {
		page = alloc_page(GFP_KERNEL);
		if (!page)
			break;
		if (!taken && !many)
			left = 3 * READ_ONCE(raw_cpu_ptr(page_zone(page)->per_cpu_pageset)->batch);
		list_add(&page->lru, &pages);
	}
	list_for_each_entry_safe(page, next, &pages, lru) {
		list_del(&page->lru);
		__free_page(page);
	}
}

static int __init lists_test(void)
{
	unsigned long unbound, bound, before, after, refill, most;
	int error;

	many = true;
	hosted_lists_test_unbound(2 * MANY);
	error = schedule_on_each_cpu(leave_pages);
	unbound = hosted_lists_test_hold(&refill);
	hosted_lists_bound();
	bound = hosted_lists_test_hold(&refill);
	many = false;
	error = error ?: schedule_on_each_cpu(leave_pages);
	before = hosted_lists_test_hold(&refill);
	most = 2 * refill + 8 * num_online_cpus();
	hosted_lists_give_back();
	after = hosted_lists_test_hold(&refill);
	pr_info("hosted_lists: %s: the processors kept %lu free pages, %lu once there was a bound, %lu after they freed more, and %lu once they were given back (error %d)\n",
		!error && bound <= most && before > refill && before <= most &&
				after <= refill ?
			"PASSED" : "FAILED",
		unbound, bound, before, after, error);
	return 0;
}
late_initcall_sync(lists_test);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr2_free_pages_the_processors_keep_go_back_to_the_host
 *
 * What the processors kept before the bound was set goes back as it is.
 *
 * Each processor then frees pages until it keeps more than its list is refilled with at once. A list
 * that reaches its bound of two refills lets go of one, so each stops between the two. The pages are
 * on the processors' lists then, and gone from them once they are given back.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/spinlock.h>
#include <linux/workqueue.h>

#include <asm/report.h>

/* More than three refills, which is what each processor takes after the bound is set, take back. */
#define MANY	4096

static bool many __initdata;
/* What a processor had no more to free of. */
static LIST_HEAD(spare);
static DEFINE_SPINLOCK(spare_lock);

/* Whether the processor it runs on keeps a refill and a half. */
static bool __init enough(struct page *page)
{
	struct per_cpu_pages *own = raw_cpu_ptr(page_zone(page)->per_cpu_pageset);
	int refill = READ_ONCE(own->batch);

	return READ_ONCE(own->count) >= refill + refill / 2;
}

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
		if (!many && enough(page))
			break;
		list_del(&page->lru);
		__free_page(page);
	}
	spin_lock(&spare_lock);
	list_splice(&pages, &spare);
	spin_unlock(&spare_lock);
}

static int __init lists_test(void)
{
	unsigned long unbound, bound, before, after, refill, most;
	struct page *page, *next;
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
	list_for_each_entry_safe(page, next, &spare, lru) {
		list_del(&page->lru);
		__free_page(page);
	}
	pr_info("hosted_lists: %s: the processors kept %lu free pages, %lu once there was a bound, %lu after they freed more, and %lu once they were given back (error %d)\n",
		!error && bound <= most && before > refill && before <= most &&
				after <= refill ?
			"PASSED" : "FAILED",
		unbound, bound, before, after, error);
	return 0;
}
late_initcall_sync(lists_test);

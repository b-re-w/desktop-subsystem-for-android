// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr4_a_page_that_was_written_is_not_taken_for_an_empty_one
 *
 * The host keeps for each page whether the kernel's memory holds nothing there (asm/host.h). A page
 * that is taken for a process alone keeps that. One that the kernel takes for something else says only
 * that it held nothing until then, and nothing at all once it is taken again: somebody may have written
 * there in between.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/printk.h>
#include <linux/sched.h>

#include <asm/host.h>

#define MARKS	(HOSTED_PAGE_EMPTY | HOSTED_PAGE_UNWRITTEN)
/* The page that was freed last is among the next few that are taken. */
#define TRIES	512

/* Takes the page `wanted` from the allocator again, for a process alone if `left`. */
static bool take(struct page *wanted, bool left)
{
	struct page *page, *next;
	LIST_HEAD(others);
	bool found = false;
	int at;

	for (at = 0; at < TRIES && !found; at++) {
		current->thread.leaves_page = left;
		page = alloc_page(GFP_HIGHUSER_MOVABLE);
		current->thread.leaves_page = false;
		if (!page)
			break;
		found = page == wanted;
		if (!found)
			list_add(&page->lru, &others);
	}
	list_for_each_entry_safe(page, next, &others, lru)
		__free_page(page);
	return found;
}

static const char *marks(void)
{
	struct page *page = alloc_page(GFP_HIGHUSER_MOVABLE);
	unsigned long at = page ? page_to_pfn(page) << PAGE_SHIFT : 0;
	struct hosted_owner *owner;

	if (!page || !hosted_host->page_owners_ready(at))
		return "no page, or no entry for it";
	owner = &hosted_host->page_owners[at >> PAGE_SHIFT];
	WRITE_ONCE(owner->guest, HOSTED_PAGE_EMPTY);
	__free_page(page);
	if (!take(page, true))
		return "the page did not come again";
	if ((READ_ONCE(owner->guest) & MARKS) != HOSTED_PAGE_EMPTY)
		return "a page for a process alone is let go of although it holds nothing";
	__free_page(page);
	if (!take(page, false))
		return "the page did not come a second time";
	if ((READ_ONCE(owner->guest) & MARKS) != HOSTED_PAGE_UNWRITTEN)
		return "the kernel's own page is taken for one that nobody writes";
	__free_page(page);
	if (!take(page, true))
		return "the page did not come a third time";
	if (READ_ONCE(owner->guest) & HOSTED_PAGE_EMPTY)
		return "a page that the kernel had is taken for one that holds nothing";
	__free_page(page);
	if (!take(page, false))
		return "the page did not come a fourth time";
	if (READ_ONCE(owner->guest) & MARKS)
		return "a page is taken for one that nobody wrote since the time before the last";
	__free_page(page);
	return NULL;
}

static int __init own_test(void)
{
	const char *wrong;

	/* The page that was freed is on this processor's list. */
	migrate_disable();
	wrong = hosted_host->page_owners ? marks() : NULL;
	migrate_enable();
	pr_info("hosted_marks: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "a page that was written is not taken for an empty one");
	return 0;
}
late_initcall_sync(own_test);

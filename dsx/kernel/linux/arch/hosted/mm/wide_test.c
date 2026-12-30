// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * x_nfr5_memory_that_programs_may_be_given_is_in_no_block_of_the_kernels_own
 *
 * With hosted_wide=on a guest process that is given any of the kernel's own memory has 2 MiB of it (own.c). So a page
 * that its caller may give to a program, as binder's buffers, comes from another block of pages than one that is for
 * the kernel alone. Without it the allocator is asked for what it always was.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/pageblock-flags.h>
#include <linux/printk.h>

#include <asm/refused.h>

/* Many, so that they are not all from what the processor kept aside before. */
#define PAGES	1024

static struct page *mine[PAGES] __initdata, *theirs[PAGES] __initdata;

static const char *__init blocks(void)
{
	unsigned int at;

	for (at = 0; at < PAGES; at++) {
		mine[at] = alloc_page(GFP_KERNEL);
		theirs[at] = alloc_page(GFP_KERNEL | __GFP_HIGHMEM);
		if (!mine[at] || !theirs[at])
			return "there is no memory";
	}
	for (at = 0; at < PAGES; at++) {
		if (get_pageblock_migratetype(mine[at]) == MIGRATE_MOVABLE)
			return "the kernel's own page is in a block of programs'";
		if (hosted_is_wide(theirs[at]))
			return "a page for a program is in a piece of 2 MiB";
		if (get_pageblock_migratetype(theirs[at]) != MIGRATE_MOVABLE)
			return "a page for a program is in a block of the kernel's own";
	}
	return NULL;
}

static int __init wide_test(void)
{
	bool was = READ_ONCE(hosted_wide);
	const char *wrong;
	unsigned int at;

	WRITE_ONCE(hosted_wide, false);
	wrong = hosted_apart(GFP_KERNEL | __GFP_HIGHMEM) == (GFP_KERNEL | __GFP_HIGHMEM) ?
			NULL : "another page is asked for where nothing is wide";
	WRITE_ONCE(hosted_wide, true);
	if (!wrong)
		wrong = blocks();
	WRITE_ONCE(hosted_wide, was);
	for (at = 0; at < PAGES; at++) {
		if (mine[at])
			__free_page(mine[at]);
		if (theirs[at])
			__free_page(theirs[at]);
	}
	pr_info("hosted_wide: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "what programs may be given was in other blocks than the kernel's own");
	return 0;
}
late_initcall_sync(wide_test);

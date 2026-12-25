// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * x_nfr2_code_in_a_compartment_knows_which_memory_is_ready
 *
 * What mm/ready.c keeps for the kernel's code in a compartment: a part is known once a page of it was
 * allocated, is not known any more before the host has it back, and is found ready again after. Where
 * no code runs in a compartment nothing is kept.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/printk.h>

#include <asm/host.h>
#include <asm/ready.h>
#include <asm/refused.h>

/* Two parts of 64 KiB. */
#define ORDER	get_order(2UL << HOSTED_READY_SHIFT)

static const char *wrong(unsigned long at)
{
	const unsigned long part = 1UL << HOSTED_READY_SHIFT;
	const unsigned long *ready = hosted_host->memory_ready;

	if (!hosted_host->inside)
		return hosted_part_known(at) ? "a kernel outside keeps what only one inside needs" : NULL;
	if (!hosted_part_known(at) || !hosted_part_known(at + part))
		return "a page was allocated in a part that is not known";
	/* Half of the second part stays, and so does what is behind it. */
	if (!hosted_memory_free(at, part + part / 2))
		return "the host does not take memory back";
	if (hosted_part_known(at))
		return "a part that went is still known";
	if (!hosted_part_known(at + part) || !test_bit((at + part) >> HOSTED_READY_SHIFT, ready))
		return "a part went of which only half was given back";
	if (!hosted_commit(at, part) || !hosted_parts_ready(at, 2 * part) || !hosted_part_known(at))
		return "a part that came back is not known again";
	return NULL;
}

static int __init ready_test(void)
{
	struct page *page;
	const char *what;

	if (!hosted_host->memory_ready) {
		pr_info("hosted_ready: PASSED: the host has all of it ready\n");
		return 0;
	}
	page = alloc_pages(GFP_KERNEL, ORDER);
	if (!page) {
		pr_info("hosted_ready: FAILED: no block of two parts\n");
		return 0;
	}
	what = wrong(page_to_phys(page));
	__free_pages(page, ORDER);
	if (what)
		pr_info("hosted_ready: FAILED: %s\n", what);
	else
		pr_info("hosted_ready: PASSED\n");
	return 0;
}
late_initcall(ready_test);

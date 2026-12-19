// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Memory the kernel has no use for goes back to the host.
 *
 * The kernel's memory is a range of addresses that the host gives memory to as the kernel
 * touches it. The host cannot see that the kernel freed a page, so it is told, and takes the
 * memory back until the page is used again. The kernel gathers what was freed for two seconds
 * first, so a page that is soon used again does not go to the host and back. The records of the
 * pages go back with them (records.c).
 */

#include <linux/init.h>
#include <linux/log2.h>
#include <linux/mm.h>
#include <linux/page_reporting.h>
#include <linux/scatterlist.h>
#include <linux/sizes.h>

#include <asm/host.h>
#include <asm/records.h>

static int give_back(struct page_reporting_dev_info *info, struct scatterlist *list,
		     unsigned int count)
{
	struct scatterlist *one;
	unsigned int at;

	/* Pages the host kept are offered again when more are freed. */
	for_each_sg(list, one, count, at) {
		if (!hosted_host->memory_free(sg_phys(one), one->length))
			return -EIO;
		hosted_records_give_back(sg_page(one), get_order(one->length));
	}
	return 0;
}

static struct page_reporting_dev_info reporting = {
	.report	= give_back,
	/* A call costs about as much for 64 KiB as for a page, and most that is freed joins up. */
	.order	= ilog2(SZ_64K >> PAGE_SHIFT),
};

static int __init reporting_start(void)
{
	return page_reporting_register(&reporting);
}
late_initcall(reporting_start);

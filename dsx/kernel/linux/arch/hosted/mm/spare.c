// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * /proc/sys/vm/extra_free_kbytes: how much more memory is kept free for a sudden need.
 *
 * A guest can say this as a part of its memory too (watermark_scale_factor), but a part of what
 * the kernel has taken up when the guest works it out is another amount once it has taken up
 * more (grow.c): what is 200 MiB of the first GiB would be 1.6 GiB of 8. So there is an amount.
 */

#include <linux/init.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/sysctl.h>
#include <trace/events/kmem.h>

#include <asm/grow.h>

#include "../../../mm/internal.h"

static int extra_free_kbytes;

/*
 * The kernel has worked out the marks of `zone` anew, which it does for many reasons, and has the
 * zone locked. All memory is in one zone.
 */
static void add_spare(void *unused, struct zone *zone)
{
	unsigned long pages = READ_ONCE(extra_free_kbytes) >> (PAGE_SHIFT - 10);

	if (zone_idx(zone) != ZONE_NORMAL)
		return;
	zone->_watermark[WMARK_LOW] += pages;
	zone->_watermark[WMARK_HIGH] += pages;
	zone->_watermark[WMARK_PROMO] += pages;
}

void hosted_spare_set(int kbytes)
{
	WRITE_ONCE(extra_free_kbytes, kbytes);
	setup_per_zone_wmarks();
}

static int spare_handler(const struct ctl_table *table, int write, void *buffer, size_t *length,
			 loff_t *position)
{
	int error = proc_dointvec_minmax(table, write, buffer, length, position);

	if (!error && write)
		hosted_spare_set(extra_free_kbytes);
	return error;
}

static const struct ctl_table spare_table[] = {
	{
		.procname	= "extra_free_kbytes",
		.data		= &extra_free_kbytes,
		.maxlen		= sizeof(extra_free_kbytes),
		.mode		= 0644,
		.proc_handler	= spare_handler,
		.extra1		= SYSCTL_ZERO,
	},
};

static int __init spare_start(void)
{
	int error = register_trace_mm_setup_per_zone_wmarks(add_spare, NULL);

	if (error)
		return error;
	return register_sysctl("vm", spare_table) ? 0 : -ENOMEM;
}
subsys_initcall(spare_start);

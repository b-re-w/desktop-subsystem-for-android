// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The free pages each processor keeps on lists of its own go back too.
 *
 * The allocator keeps some free pages for each processor, so that the next allocation there takes
 * no lock. They are on none of the lists that free memory is reported from, so the host has its
 * memory behind them for as long as nothing on that processor needs them.
 */

#include <linux/cpumask.h>
#include <linux/gfp.h>
#include <linux/mm.h>
#include <linux/mmzone.h>

#include <asm/report.h>

/* How many pages the processors keep, and in `refill` how many one refill for each brings. */
static unsigned long lists_hold(unsigned long *refill)
{
	unsigned long pages = 0;
	struct zone *zone;
	int cpu;

	*refill = 0;
	for_each_populated_zone(zone) {
		for_each_online_cpu(cpu) {
			struct per_cpu_pages *own = per_cpu_ptr(zone->per_cpu_pageset, cpu);

			pages += READ_ONCE(own->count);
			*refill += READ_ONCE(own->batch);
		}
	}
	return pages;
}

/*
 * Called as a round of reports ends. What goes back here makes blocks that the next round reports.
 *
 * It is only done for more than what one refill for each processor brings. A page freed by a
 * processor at rest would otherwise be followed by a round, the round by a refill of its list, and
 * that by another round, without an end.
 */
void hosted_lists_give_back(void)
{
	unsigned long refill;

	if (lists_hold(&refill) > refill)
		drain_all_pages(NULL);
}

#ifdef CONFIG_HOSTED_TEST_MEMORY
unsigned long hosted_lists_test_hold(unsigned long *refill)
{
	return lists_hold(refill);
}
#endif

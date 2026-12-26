// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The free pages each processor keeps on lists of its own go back too.
 *
 * The allocator keeps some free pages for each processor, so that the next allocation there takes
 * no lock. They are on none of the lists that free memory is reported from, so the host has its
 * memory behind them for as long as nothing on that processor needs them.
 *
 * Nothing in the allocator takes them from a processor at rest: it lowers what a processor may keep
 * to four refills at the least, 252 pages, and each keeps those for good. So that floor is lower
 * here, for a refill of half the size.
 */

#include <linux/cpumask.h>
#include <linux/gfp.h>
#include <linux/memory_hotplug.h>
#include <linux/mm.h>
#include <linux/mmzone.h>

#include <asm/report.h>

/* The most pages that one refill brings, and that a processor keeps. */
#define REFILL	31
#define KEPT	(2 * REFILL)

/*
 * The allocator works both numbers out again when a processor comes, or when a program sets how much
 * memory is to stay free, as Android does while it starts. A round of reports calls this, so the
 * numbers are these again soon after.
 *
 * What a processor took before that stays with it: it lets go of one refill for each page it frees,
 * so one that frees little keeps the rest, and the allocator lets each have thousands of pages where
 * there are few processors. So all of it goes back when the numbers change.
 *
 * A block of 2 MiB is not held to the number: a refill of those brings two. The kernel takes hardly
 * any, as programs get none, and the next hosted_lists_give_back() takes back one that is left over.
 */
void hosted_lists_bound(void)
{
	bool changed = false;
	struct zone *zone;
	int cpu;

	/* Who takes memory away has the lists turned off meanwhile. */
	get_online_mems();
	for_each_populated_zone(zone) {
		if (zone->pageset_batch <= REFILL && zone->pageset_high_max <= KEPT)
			continue;
		zone->pageset_batch = min(zone->pageset_batch, REFILL);
		zone->pageset_high_min = zone->pageset_high_max = 2 * zone->pageset_batch;
		for_each_possible_cpu(cpu) {
			struct per_cpu_pages *own = per_cpu_ptr(zone->per_cpu_pageset, cpu);

			WRITE_ONCE(own->batch, zone->pageset_batch);
			WRITE_ONCE(own->high_min, zone->pageset_high_min);
			WRITE_ONCE(own->high_max, zone->pageset_high_max);
		}
		changed = true;
	}
	put_online_mems();
	if (changed)
		drain_all_pages(NULL);
}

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
 * Called once a round of reports is over. What goes back here makes blocks that the next round reports.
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
/* Lets each processor keep `most` pages, as the allocator does where there are few of them. */
void hosted_lists_test_unbound(int most)
{
	struct zone *zone;
	int cpu;

	for_each_populated_zone(zone) {
		zone->pageset_high_min = zone->pageset_high_max = most;
		for_each_possible_cpu(cpu) {
			struct per_cpu_pages *own = per_cpu_ptr(zone->per_cpu_pageset, cpu);

			WRITE_ONCE(own->high_max, most);
			WRITE_ONCE(own->high_min, most);
		}
	}
}

unsigned long hosted_lists_test_hold(unsigned long *refill)
{
	return lists_hold(refill);
}
#endif

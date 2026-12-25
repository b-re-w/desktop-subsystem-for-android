// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Free blocks that are smaller than what is reported go back to the host too.
 *
 * Page reporting (report.c) tells the host of free blocks of 64 KiB and more as they come. Most
 * that is freed joins up to such blocks. What does not is free pages between pages in use, and the
 * host has its memory behind each. Telling it of them as they come would cost a call for a page
 * that is mostly used again at once. So all of them are told in one pass, and only when much was
 * freed that nobody is about to use again:
 *
 * - address spaces have ended that together had a real share of the memory of processes: an app was
 *   closed, whatever else is still open;
 * - Android lets go of a wake lock, which it does each time the screen goes off;
 * - the host says that nobody looks at the guest any more (HOSTED_IRQ_LET_GO), as it does when it
 *   has the guest's processes let go of what they only keep;
 * - the host's memory ran short, and the kernel dropped pages of files (shortage.c). This one does not
 *   wait for the two seconds below.
 *
 * The pass is part of the round of reports that follows, which comes two seconds after memory was
 * freed, so what ends together makes one pass. A block that was told is marked as reporting marks
 * its own, and is passed over until it was used.
 *
 * What sleeping threads do not use of their kernel stacks goes in the same pass (stacks.c), and the
 * pieces that hold nothing any more are closed after it (away.c).
 */

#include <linux/atomic.h>
#include <linux/errno.h>
#include <linux/ktime.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/mm_types.h>
#include <linux/mmzone.h>
#include <linux/page-isolation.h>
#include <linux/proc_fs.h>
#include <linux/sched.h>
#include <linux/seq_file.h>
#include <linux/sizes.h>
#include <linux/vmstat.h>

#include <asm/host.h>
#include <asm/own.h>
#include <asm/refused.h>
#include <asm/report.h>

#include "../../../mm/internal.h"

/* Blocks that are off the allocator's lists at once, as many as reporting takes. */
#define AT_ONCE		32
/* Blocks looked at before the zone's lock is let go, so that nobody waits long for it. */
#define LOOK_AT		1024
/* The part of the pages of processes that has to end for a pass, and the least that is worth one. */
#define REAL_SHARE	32
#define LEAST		((unsigned long)(SZ_1M >> PAGE_SHIFT))

/* The pages of processes that ended since the last pass. */
static atomic_long_t ended = ATOMIC_LONG_INIT(0);
static bool wanted;

/* What /proc/hosted_small says. */
static atomic_long_t asked_by_ends = ATOMIC_LONG_INIT(0);
static atomic_long_t asked_by_rest = ATOMIC_LONG_INIT(0);
static atomic_long_t asked_by_host = ATOMIC_LONG_INIT(0);
static atomic_long_t asked_by_shortage = ATOMIC_LONG_INIT(0);
static struct {
	unsigned long passes, blocks, pages, looked, last_us, longest_us, closed, close_us;
} done;

static void ask(atomic_long_t *by)
{
	atomic_long_inc(by);
	WRITE_ONCE(wanted, true);
	hosted_report_round();
}

/* `mm` is about to let go of its pages. */
void hosted_small_ending(struct mm_struct *mm)
{
	mm->context.had = get_mm_counter(mm, MM_ANONPAGES);
}

/* `mm` is gone, and its pages are free. */
void hosted_small_ended(struct mm_struct *mm)
{
	unsigned long all = global_node_page_state(NR_ANON_MAPPED);
	unsigned long had = mm->context.had;

	if (!had)
		return;
	mm->context.had = 0;
	had = atomic_long_add_return(had, &ended);
	/* What ended is not in `all` any more. */
	if (had >= max((all + had) / REAL_SHARE, LEAST) && !READ_ONCE(wanted))
		ask(&asked_by_ends);
}

/* Nobody looks at the guest any more (let_go.c). With the wake lock of then it makes one pass. */
void hosted_small_let_go(void)
{
	ask(&asked_by_host);
}

/* The kernel dropped what it could, and the host waits for the memory. */
void hosted_small_shortage(void)
{
	ask(&asked_by_shortage);
	hosted_report_now();
}

#ifdef CONFIG_PM_WAKELOCKS
int __real_pm_wake_unlock(const char *name);
int __wrap_pm_wake_unlock(const char *name);

/*
 * A program of the guest lets go of a wake lock (--wrap in the Makefile). Android writes one as the
 * screen goes off whether it held it or not, so the answer says nothing here but for who may not.
 */
int __wrap_pm_wake_unlock(const char *name)
{
	int error = __real_pm_wake_unlock(name);

	if (error != -EPERM)
		ask(&asked_by_rest);
	return error;
}
#endif

/*
 * Takes blocks off one list that the host was not told of, up to AT_ONCE. `left` is how many are to
 * be looked at still, and 0 once the end of the list was reached.
 */
static unsigned int take(struct zone *zone, unsigned int order, int type, struct page **blocks,
			 unsigned long *left)
{
	struct list_head *list = &zone->free_area[order].free_list[type];
	unsigned long looked = 0;
	unsigned int count = 0;
	struct page *page, *next;

	spin_lock_irq(&zone->lock);
	list_for_each_entry_safe(page, next, list, buddy_list) {
		if (count == AT_ONCE || looked == LOOK_AT) {
			/* The next look starts here. What was passed over is behind it then. */
			if (!list_is_first(&page->buddy_list, list))
				list_rotate_to_front(&page->buddy_list, list);
			*left -= min(*left, looked);
			goto out;
		}
		looked++;
		if (PageReported(page))
			continue;
		/* The zone is down to its reserve: nothing more is taken from it. */
		if (!__isolate_free_page(page, order))
			break;
		blocks[count++] = page;
	}
	*left = 0;
out:
	spin_unlock_irq(&zone->lock);
	done.looked += looked;
	return count;
}

static void put_back(struct zone *zone, unsigned int order, struct page **blocks,
		     unsigned int count, unsigned int told)
{
	unsigned int at;

	spin_lock_irq(&zone->lock);
	for (at = 0; at < count; at++) {
		__putback_isolated_page(blocks[at], order, get_pageblock_migratetype(blocks[at]));
		/* One that joined another is a block the host was not told of as a whole. */
		if (at < told && PageBuddy(blocks[at]) && buddy_order(blocks[at]) == order)
			__SetPageReported(blocks[at]);
	}
	spin_unlock_irq(&zone->lock);
}

/* Whether the host took all that it was told of. */
static bool list_told(struct zone *zone, unsigned int order, int type)
{
	unsigned long left = READ_ONCE(zone->free_area[order].nr_free);
	struct page *blocks[AT_ONCE];
	unsigned int count, told;

	while (left) {
		count = take(zone, order, type, blocks, &left);
		for (told = 0; told < count; told++)
			if (!hosted_host->memory_free(page_to_phys(blocks[told]),
						      PAGE_SIZE << order))
				break;
		if (count)
			put_back(zone, order, blocks, count, told);
		if (told)
			hosted_room_came();
		done.blocks += told;
		done.pages += (unsigned long)told << order;
		if (told < count)
			return false;
		cond_resched();
	}
	return true;
}

/* A round of reports is over, and `order` is the smallest it told of. */
void hosted_small_give_back(unsigned int order)
{
	struct zone *zone;
	unsigned int at;
	unsigned long took;
	ktime_t start, closing;
	int type;

	if (!READ_ONCE(wanted))
		return;
	/* Who ends from here on asks again. */
	atomic_long_set(&ended, 0);
	xchg(&wanted, false);
	start = ktime_get();
	hosted_stacks_give_back();
	/* What the processors keep joins the rest first. */
	drain_all_pages(NULL);
	for_each_populated_zone(zone)
		for (at = 0; at < order; at++)
			for (type = 0; type < MIGRATE_TYPES; type++)
				if (!is_migrate_isolate(type) && !list_told(zone, at, type))
					goto out;
	closing = ktime_get();
	done.closed += hosted_away_give_back();
	done.close_us = ktime_us_delta(ktime_get(), closing);
out:
	took = ktime_us_delta(ktime_get(), start);
	done.passes++;
	done.last_us = took;
	done.longest_us = max(done.longest_us, took);
}

unsigned long hosted_away_closed(void)
{
	return READ_ONCE(done.closed);
}

#ifdef CONFIG_HOSTED_TEST_MEMORY
unsigned long hosted_small_passes(void)
{
	return READ_ONCE(done.passes);
}

void hosted_small_test(void)
{
	WRITE_ONCE(wanted, true);
	hosted_report_round_now();
}
#endif

static int small_show(struct seq_file *out, void *unused)
{
	/* The host is asked once for each block. */
	seq_printf(out, "passes %lu\nasked_by_ends %lu\nasked_by_rest %lu\nasked_by_host %lu\nasked_by_shortage %lu\nblocks %lu\npages %lu\nlooked_at %lu\nlast_us %lu\nlongest_us %lu\nstack_pages %lu\nclosed %lu\nclose_us %lu\nmade_again %lu\nstacks_us %lu\nstack_longest_ns %lu\n",
		   done.passes, atomic_long_read(&asked_by_ends), atomic_long_read(&asked_by_rest),
		   atomic_long_read(&asked_by_host), atomic_long_read(&asked_by_shortage),
		   done.blocks, done.pages, done.looked, done.last_us, done.longest_us,
		   hosted_stacks_given(), done.closed, done.close_us, hosted_pieces_again(),
		   hosted_stacks_us(), hosted_stacks_longest_ns());
	return 0;
}

static int __init small_start(void)
{
	return proc_create_single("hosted_small", 0444, NULL, small_show) ? 0 : -ENOMEM;
}
late_initcall(small_start);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Memory the kernel takes up when it needs it.
 *
 * The kernel keeps 64 bytes about every page it has, used or not: 128 MiB for 8 GiB. So it starts
 * with the first part of the memory the host gives, and takes up the rest a section at a time,
 * before it would have to look for pages to give up. What it has not taken up counts as free
 * memory all the same, since it is there for whoever asks: a program that reads how much memory
 * the machine has sees all of it.
 *
 * Every page that is handed out passes hosted_memory_used(), so nothing has to look at the
 * free memory from time to time.
 */

#include <linux/init.h>
#include <linux/irq_work.h>
#include <linux/memblock.h>
#include <linux/memory_hotplug.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/oom.h>
#include <linux/pfn.h>
#include <linux/sched/mm.h>
#include <linux/sched/task.h>
#include <linux/vmstat.h>
#include <linux/wait.h>
#include <linux/workqueue.h>

#include <asm/grow.h>
#include <asm/host.h>

#define SECTION_SIZE	(1UL << SECTION_SIZE_BITS)

/* The memory not taken up yet, in bytes from the start of memory: whole sections. */
static unsigned long rest_at, rest_end;
/* Set from when more is asked for until it is there, and for good after a failure. */
static bool asked = true;

static struct workqueue_struct *queue;
static DECLARE_WAIT_QUEUE_HEAD(added);

/*
 * How much of `size` bytes of memory the kernel starts with. The guest's first files, up to
 * `files_end`, are in it.
 */
unsigned long __init hosted_memory_first(unsigned long size, unsigned long files_end)
{
	unsigned long first = ALIGN(max(HOSTED_MEMORY_FIRST, files_end), SECTION_SIZE);

	if (first >= size)
		return size;
	rest_at = first;
	/* A last part that is no whole section is left out. */
	rest_end = ALIGN_DOWN(size, SECTION_SIZE);
	return first;
}

/*
 * The kernel calls this after it has handed its first memory to the page allocator, and before it
 * works out from the size of memory how many threads and open files there may be. From here on
 * the rest is memory of the machine that is free.
 */
void __init arch_task_cache_init(void)
{
	unsigned long pages = PFN_DOWN(rest_end - rest_at);

	if (!pages)
		return;
	memblock_add(rest_at, rest_end - rest_at);
	totalram_pages_add(pages);
	atomic_long_add(pages, &vm_zone_stat[NR_FREE_PAGES]);
}

static struct zone *zone(void)
{
	return &NODE_DATA(0)->node_zones[ZONE_NORMAL];
}

/*
 * Whether fewer than `spare` pages are free beyond those at which the kernel stops looking for
 * pages to give up. This is the zone's own count, without what is not taken up.
 */
static bool short_of(unsigned long spare)
{
	return zone_page_state(zone(), NR_FREE_PAGES) < high_wmark_pages(zone()) + spare;
}

static int take_section(void)
{
	unsigned long at = rest_at;
	int error = add_memory(0, at, SECTION_SIZE, MHP_NONE);

	if (!error && !pfn_to_online_page(PFN_DOWN(at)))
		error = -EBUSY;
	if (error)
		return error;
	/* The pages count for themselves now. */
	totalram_pages_add(-(long)PAGES_PER_SECTION);
	atomic_long_sub(PAGES_PER_SECTION, &vm_zone_stat[NR_FREE_PAGES]);
	max_low_pfn = PFN_DOWN(at + SECTION_SIZE);
	max_pfn = max_low_pfn;
	WRITE_ONCE(rest_at, at + SECTION_SIZE);
	wake_up_all(&added);
	return 0;
}

static void take_more(struct work_struct *work)
{
	/*
	 * The records of the new pages come from the memory there is. To wait for more of it here
	 * would be to wait for this.
	 */
	unsigned int flags = memalloc_noreclaim_save();
	int error = 0;

	while (!error && rest_at < rest_end && short_of(2 * PAGES_PER_SECTION))
		error = take_section();
	memalloc_noreclaim_restore(flags);
	if (error)
		pr_err("hosted: no more of the memory could be taken up (%d)\n", error);
	else
		WRITE_ONCE(asked, false);
}
static DECLARE_WORK(more, take_more);

/* A page may be handed out where the scheduler holds its locks, which waking a worker takes. */
static void ask(struct irq_work *work)
{
	queue_work(queue, &more);
}
static DEFINE_IRQ_WORK(asking, ask);

void hosted_memory_used(void)
{
	if (READ_ONCE(asked) || READ_ONCE(rest_at) >= rest_end || !short_of(PAGES_PER_SECTION))
		return;
	if (!xchg(&asked, true))
		irq_work_queue(&asking);
}

/*
 * The kernel found no page and is about to end a program. It need not while there is memory to
 * take up: it looks again once some has come.
 */
static int before_ending_one(struct notifier_block *block, unsigned long unused, void *freed)
{
	unsigned long at = READ_ONCE(rest_at);

	if (at >= rest_end)
		return NOTIFY_OK;
	queue_work(queue, &more);
	if (wait_event_timeout(added, READ_ONCE(rest_at) != at, HZ))
		*(unsigned long *)freed += PAGES_PER_SECTION;
	return NOTIFY_OK;
}
static struct notifier_block ending = { .notifier_call = before_ending_one };

static int __init grow_start(void)
{
	int error;

	if (rest_at >= rest_end)
		return 0;
	/* With a thread of its own to fall back on: no new one can be made without memory. */
	queue = alloc_workqueue("hosted_memory", WQ_MEM_RECLAIM | WQ_UNBOUND, 1);
	if (!queue)
		return -ENOMEM;
	error = register_oom_notifier(&ending);
	if (error)
		return error;
	mhp_set_default_online_type(MMOP_ONLINE_KERNEL);
	WRITE_ONCE(asked, false);
	return 0;
}
subsys_initcall(grow_start);

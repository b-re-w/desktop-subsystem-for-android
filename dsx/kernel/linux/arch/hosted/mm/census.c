// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the guest's memory is, told to the host when it asks (HOSTED_IRQ_CENSUS).
 *
 * The host sees a process of its own for each process of the guest, and sections of memory they
 * all share. Which program of the guest each one runs, and what the sections are used for, only
 * the kernel knows: the name a program has now (an app takes its own long after its process was
 * made), whose it is, and the counters of /proc/vmstat. All of it is read when the host asks and
 * nothing is kept for it, so while nobody looks it costs nothing.
 *
 * It is read by a worker, so the interrupt only wakes it, and it holds no lock that a fault waits
 * for: a task is found under RCU, its name is read as /proc/<pid>/cmdline is, with the space held
 * for reading as a fault holds it, and the counters and the records of pages are read as they are.
 *
 * Each page that is in the host's memory is under one use, by its record (uses.h), so what the host counts
 * and what is said here are of the same pages. Whatever is left says that something here has no name yet.
 */

#include <linux/cpumask.h>
#include <linux/cred.h>
#include <linux/log2.h>
#include <linux/memory_hotplug.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/page-flags.h>
#include <linux/pageblock-flags.h>
#include <linux/percpu.h>
#include <linux/pid.h>
#include <linux/pid_namespace.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uidgid.h>
#include <linux/vmalloc.h>
#include <linux/vmstat.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/host_table.h>
#include <asm/hosted_link.h>
#include <asm/records.h>
#include <asm/report.h>
#include <asm/spent.h>
#include <asm/walks.h>

#include "../fs/places.h"
#include "../../../mm/slab.h"
#include "uses.h"

/* What census_done() gets, in its order (dsx/kernel/census.rs, Figures), in KiB. */
enum {
	FIGURE_SHARED,		/* memory that programs made to share */
	FIGURE_FILES,		/* contents of files */
	FIGURE_NAMES,		/* names and inodes, which can be dropped */
	FIGURE_RECORDS,		/* the kernel's other records */
	FIGURE_TABLES,		/* page tables */
	FIGURE_STACKS,		/* the threads' stacks in the kernel */
	FIGURE_PER_CPU,
	FIGURE_LENT,		/* memory that programs of the host share (net/link.c) */
	FIGURE_FREE,		/* free blocks too small to go back, in memory (mm/small.c) */
	FIGURE_IN_PLACE,	/* pages of files of the host that programs have (fs/places.c) */
	FIGURE_PROGRAMS,	/* programs' own memory that is kept here, as several have it since a fork */
	FIGURE_ITSELF,		/* the kernel's image, and what it took as it started */
	FIGURE_PAGES,		/* the records of pages, and whose each is (records.c, own.c) */
	FIGURES
};

/* The longest name that is told. A longer one is cut. */
#define NAME_ROOM	256

#define KIB(pages)	((unsigned long)(pages) << (PAGE_SHIFT - 10))

/* The name of `task`: the first word of its command line, or what the kernel calls it. */
static unsigned long name_of(struct task_struct *task, char *name)
{
	int length = get_cmdline(task, name, NAME_ROOM);
	char comm[TASK_COMM_LEN];

	if (length > 0)
		length = strnlen(name, length);
	if (length > 0)
		return length;
	get_task_comm(comm, task);
	return strscpy(name, comm, NAME_ROOM);
}

static void tell_process(struct task_struct *task, pid_t pid, char *name)
{
	struct mm_struct *mm = get_task_mm(task);
	unsigned long length;

	/* One of the kernel's own, or one that ends. */
	if (!mm)
		return;
	if (mm->context.space) {
		length = name_of(task, name);
		hosted_host->census_process(mm->context.space, pid,
					    from_kuid(&init_user_ns, task_uid(task)),
					    READ_ONCE(task->signal->oom_score_adj), name, length);
	}
	/* The last of a space may go here, which takes long: not in this worker. */
	mmput_async(mm);
}

static void tell_processes(char *name)
{
	struct task_struct *task;
	struct pid *pid;
	int number = 1;

	for (;;) {
		rcu_read_lock();
		pid = find_ge_pid(number, &init_pid_ns);
		if (!pid) {
			rcu_read_unlock();
			return;
		}
		number = pid_nr(pid);
		task = pid_task(pid, PIDTYPE_TGID);
		if (task)
			get_task_struct(task);
		rcu_read_unlock();
		if (task) {
			tell_process(task, number, name);
			put_task_struct(task);
		}
		number++;
		cond_resched();
	}
}

/* What a look at each page of the kernel's memory found, in pages that the host has in memory. */
struct looked {
	unsigned long in[USES];
	/* Of the slabs, those whose objects can be dropped, as names of files. */
	unsigned long names;
};

/* A page that is in no free block, and is in the host's memory. */
static void look_at(struct looked *looked, struct page *page)
{
	struct folio *folio;
	struct slab *slab;
	enum use use;

	rcu_read_lock();
	use = hosted_use(page);
	if (use == USE_SLAB) {
		folio = page_folio(page);
		slab = folio_slab(folio);
		if (slab && READ_ONCE(slab->slab_cache) && slab->slab_cache->flags & SLAB_RECLAIM_ACCOUNT)
			looked->names++;
	}
	rcu_read_unlock();
	looked->in[use]++;
}

/*
 * Blocks that are smaller than a piece go back too, in a pass now and then (mm/small.c), and the
 * mark of a block says that it did. What a processor keeps is free and held.
 *
 * A block that was not told of may have no memory of the host's all the same: nobody touched it, or
 * its bytes were in the process that used it. With `there`, room for a byte for each page of a
 * pageblock, the host is asked which pages have some.
 *
 * The records are read as they are, without the zone's lock: a block that is taken meanwhile makes
 * the count wrong by that block. A large free block is one step, so this looks at the pages in use
 * and at little else. With `looked`, which needs `there`, it says what those are used for.
 */
static void count_free(struct hosted_free *free, unsigned char *there, struct looked *looked)
{
	unsigned long end = PFN_DOWN(hosted_host->memory_size), pfn, pages;
	unsigned long asked = ULONG_MAX, block, i;
	bool is_free;
	unsigned int order, whole = ilog2(HOSTED_SHARE_PIECE) - PAGE_SHIFT;
	unsigned long kept = 0;
	struct zone *zone;
	int cpu;

	*free = (struct hosted_free){};
	for (pfn = 0; pfn < end; pfn += pages) {
		struct page *page = pfn_to_page(pfn);

		pages = 1;
		if (IS_ALIGNED(pfn, pageblock_nr_pages)) {
			cond_resched();
			/* Inside a free block, and its records may not be there. */
			if (!pfn_to_online_page(pfn)) {
				pages = pageblock_nr_pages;
				continue;
			}
		}
		is_free = PageBuddy(page);
		if (!is_free && !looked)
			continue;
		block = ALIGN_DOWN(pfn, pageblock_nr_pages);
		if (!is_free) {
			if (block != asked) {
				hosted_host->memory_held(PFN_PHYS(block), pageblock_nr_pages, there);
				asked = block;
			}
			if (there[pfn - block])
				look_at(looked, page);
			continue;
		}
		order = READ_ONCE(page_private(page));
		if (order > MAX_PAGE_ORDER || !IS_ALIGNED(pfn, 1UL << order))
			continue;
		pages = 1UL << order;
		if (order >= whole)
			continue;
		if (!PageReported(page)) {
			free->held += pages;
			if (!there)
				continue;
			if (block != asked) {
				hosted_host->memory_held(PFN_PHYS(block), pageblock_nr_pages, there);
				asked = block;
			}
			for (i = 0; i < pages; i++)
				free->in_memory += there[pfn - block + i];
			continue;
		}
		free->told += pages;
	}
	for_each_populated_zone(zone)
		for_each_online_cpu(cpu)
			kept += READ_ONCE(per_cpu_ptr(zone->per_cpu_pageset, cpu)->count);
	free->kept = kept;
	free->held += kept;
	/* They were used a moment ago, so they are taken to have memory. */
	free->in_memory += kept;
}

void hosted_free_count(struct hosted_free *free)
{
	count_free(free, NULL, NULL);
}

static unsigned long less(unsigned long all, unsigned long part)
{
	return all - min(all, part);
}

static void census(struct work_struct *work)
{
	unsigned long figures[FIGURES], stacks, per_cpu, areas, others;
	const unsigned long *in;
	struct looked *looked;
	unsigned char *there;
	struct hosted_free free;
	char *name = kmalloc(NAME_ROOM, GFP_KERNEL);

	hosted_spent_say();
	hosted_waits_say();
	hosted_walks_say();
	hosted_host->census_begin();
	if (name)
		tell_processes(name);
	kfree(name);

	looked = kzalloc(sizeof(*looked), GFP_KERNEL);
	there = kmalloc(pageblock_nr_pages, GFP_KERNEL);
	if (!looked || !there) {
		/* Nothing is known then: the host hears of no figures. */
		kfree(there);
		kfree(looked);
		hosted_host->census_done(NULL, 0);
		return;
	}
	count_free(&free, there, looked);
	kfree(there);
	in = looked->in;

	/*
	 * Of the pages whose records say nothing, these three have counters, which also have what the host does
	 * not have in memory. Most of a sleeping thread's stack went back (stacks.c), so that is asked.
	 */
	stacks = IS_ENABLED(CONFIG_PAGE_REPORTING) ? hosted_stacks_there() :
		 global_node_page_state(NR_KERNEL_STACK_KB) >> (PAGE_SHIFT - 10);
	per_cpu = pcpu_nr_pages();
	areas = less(vmalloc_nr_pages(), global_node_page_state(NR_KERNEL_STACK_KB) >> (PAGE_SHIFT - 10));
	/* What the processors keep is with what is free, and the rest of these are parts of larger blocks. */
	others = in[USE_OTHER] + less(in[USE_NOBODY], free.kept);
	stacks = min(stacks, others);
	per_cpu = min(per_cpu, others - stacks);
	areas = min(areas, others - stacks - per_cpu);

	figures[FIGURE_SHARED] = KIB(in[USE_SHMEM]);
	figures[FIGURE_FILES] = KIB(in[USE_FILES] + in[USE_BUFFERS]);
	figures[FIGURE_NAMES] = KIB(looked->names);
	figures[FIGURE_RECORDS] = KIB(less(in[USE_SLAB], looked->names) + in[USE_LARGE_KMALLOC] + areas);
	figures[FIGURE_TABLES] = KIB(in[USE_TABLES]);
	figures[FIGURE_STACKS] = KIB(stacks);
	figures[FIGURE_PER_CPU] = KIB(per_cpu);
	figures[FIGURE_LENT] = hosted_link_lent() >> 10;
	figures[FIGURE_FREE] = KIB(free.in_memory);
	figures[FIGURE_IN_PLACE] = KIB(hosted_places_mapped());
	figures[FIGURE_PROGRAMS] = KIB(in[USE_ANONYMOUS] + in[USE_ANONYMOUS_FORKED]);
	figures[FIGURE_ITSELF] = KIB(in[USE_RESERVED]);
	/* Pages of files of the host have records too, elsewhere (fs/places.c). Each page's owner is two words. */
	figures[FIGURE_PAGES] = KIB(hosted_records_there()) + (places_records() >> 10) +
				(hosted_owners_there() << (hosted_host->page_owners_shift - PAGE_SHIFT)) *
				2 * sizeof(long) / SZ_1K;
	kfree(looked);
	hosted_host->census_done(figures, FIGURES);
	hosted_resident_say();
}
static DECLARE_WORK(census_work, census);

void hosted_census_interrupt(void)
{
	schedule_work(&census_work);
}

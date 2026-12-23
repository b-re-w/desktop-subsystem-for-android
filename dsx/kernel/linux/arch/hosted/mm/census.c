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
 */

#include <linux/cpumask.h>
#include <linux/cred.h>
#include <linux/log2.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/page-flags.h>
#include <linux/percpu.h>
#include <linux/pid.h>
#include <linux/pid_namespace.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uidgid.h>
#include <linux/vmstat.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/host_table.h>
#include <asm/hosted_link.h>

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
	FIGURE_FREE,		/* free blocks too small for the host to take back */
	FIGURE_IN_PLACE,	/* pages of files of the host that programs have (fs/places.c) */
	FIGURES
};

/* The longest name that is told. A longer one is cut. */
#define NAME_ROOM	256
/* How many pages the host names at a time. */
#define OWNED_ROOM	(PAGE_SIZE / sizeof(unsigned long))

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

/*
 * The pages that the counters have and whose bytes are in the memory of the process that uses
 * them (mm/own.c): of files into `files`, of memory made to share into `shared`. The host names
 * the pages, as it knows where to look for them.
 */
static void count_owned(unsigned long *owned, unsigned long *files, unsigned long *shared)
{
	unsigned long from = 0, count, i;

	do {
		count = hosted_host->census_owned(from, owned, OWNED_ROOM);
		for (i = 0; i < count; i++) {
			struct folio *folio = page_folio(pfn_to_page(owned[i] >> PAGE_SHIFT));

			/* It may be freed meanwhile: it is then of no file, or of another. */
			if (folio_test_anon(folio) || !READ_ONCE(folio->mapping))
				continue;
			if (folio_test_swapbacked(folio))
				++*shared;
			else
				++*files;
		}
		if (count)
			from = owned[count - 1] + PAGE_SIZE;
		cond_resched();
	} while (count == OWNED_ROOM);
}

/* Free pages in blocks too small to be given back (mm/report.c), those a processor keeps too. */
static unsigned long free_pages_held(void)
{
	unsigned int order, whole = ilog2(HOSTED_SHARE_PIECE) - PAGE_SHIFT;
	unsigned long pages = 0;
	struct zone *zone;
	int cpu;

	for_each_populated_zone(zone) {
		for (order = 0; order < whole; order++)
			pages += READ_ONCE(zone->free_area[order].nr_free) << order;
		for_each_online_cpu(cpu)
			pages += READ_ONCE(per_cpu_ptr(zone->per_cpu_pageset, cpu)->count);
	}
	return pages;
}

static unsigned long less(unsigned long all, unsigned long part)
{
	return all - min(all, part);
}

static void census(struct work_struct *work)
{
	unsigned long figures[FIGURES], files = 0, shared = 0, *owned;
	char *name = kmalloc(NAME_ROOM, GFP_KERNEL);

	hosted_host->census_begin();
	if (name)
		tell_processes(name);
	kfree(name);

	owned = kmalloc_array(OWNED_ROOM, sizeof(*owned), GFP_KERNEL);
	if (!owned) {
		/* Without them the counters say too much: the host hears of no figures. */
		hosted_host->census_done(NULL, 0);
		return;
	}
	count_owned(owned, &files, &shared);
	kfree(owned);

	/* NR_FILE_PAGES has the pages of memory made to share too. */
	figures[FIGURE_SHARED] = KIB(less(global_node_page_state(NR_SHMEM), shared));
	figures[FIGURE_FILES] = KIB(less(less(global_node_page_state(NR_FILE_PAGES),
					      global_node_page_state(NR_SHMEM)), files));
	figures[FIGURE_NAMES] = KIB(global_node_page_state_pages(NR_SLAB_RECLAIMABLE_B));
	figures[FIGURE_RECORDS] = KIB(global_node_page_state_pages(NR_SLAB_UNRECLAIMABLE_B));
	figures[FIGURE_TABLES] = KIB(global_node_page_state(NR_PAGETABLE));
	figures[FIGURE_STACKS] = global_node_page_state(NR_KERNEL_STACK_KB);
	figures[FIGURE_PER_CPU] = KIB(pcpu_nr_pages());
	figures[FIGURE_LENT] = hosted_link_lent() >> 10;
	figures[FIGURE_FREE] = KIB(free_pages_held());
	figures[FIGURE_IN_PLACE] = KIB(hosted_places_mapped());
	hosted_host->census_done(figures, FIGURES);
}
static DECLARE_WORK(census_work, census);

void hosted_census_interrupt(void)
{
	schedule_work(&census_work);
}

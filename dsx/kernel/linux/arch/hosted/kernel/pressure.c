// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Pressure (PSI) beside guest threads that the host lets go (HOSTED_LEFT_AWAY). "Full" says that
 * somebody waits for memory or a disk while nobody works. The task of a let-go thread sleeps, so its
 * work would be none, and one task that waits would make a whole guest stand still in the figures.
 *
 * These are the kernel's own figures: /proc/pressure/io and cpu, and the files of the first cgroup.
 * /proc/pressure/memory, by which Android's lmkd ends apps, is the host's (mm/pressure.c): the host
 * sees its threads run by itself, let go or not.
 *
 * The kernel cannot count such a thread as one that works from the letting go until it asks: it waits
 * on futexes and in other calls of the host's by itself, unseen, as most threads of an app do most
 * of the time. Counted so, they would hide every stall. The time the host ran the thread says it.
 *
 * Linux has the time of each state for each processor, and weighs a processor's by how long it was
 * not idle (collect_percpu_times). A thread that computes on another processor than the one that
 * waits adds to that weight there. So before Linux collects, what let-go threads ran since the last
 * time is added as such time of processors that were idle, as if the threads had run on them. There
 * is no new clock: Linux collects while something waits, and when somebody reads.
 */

#include <linux/cpumask.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/math64.h>
#include <linux/percpu.h>
/* What the next one is made of. */
#include <linux/workqueue.h>
#include <linux/psi.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/sched/clock.h>
#include <linux/seq_file.h>
#include <linux/spinlock.h>
#include <linux/timer.h>

#include <asm/host.h>
#include <asm/pass.h>

#include "../../../kernel/sched/sched.h"
#include "../../../kernel/workqueue_internal.h"

/*
 * Linux keeps the times in 32 bits of nanoseconds and collects them at least so often while tasks
 * change. No more than this is ever added at once, so that they do not run over between two times.
 */
#define LONGEST (2 * NSEC_PER_SEC)

/* What was found of a processor the last time. */
struct found {
	/* How long it was not idle, as Linux counts. */
	u32 worked;
	/* How long something waited there: of all kinds together, to see that anything did. */
	u32 waited;
	/* What was counted there of let-go threads (hosted_ran_on). */
	u64 ran;
	/* What it still has room for this time. */
	u64 room;
};

static DEFINE_PER_CPU(struct found, found_of);
/* Over all of them, and the time of that last time. */
static DEFINE_SPINLOCK(found_lock);
static u64 found_at;

/* How long `cpu` was in `state`, also until now when it is. A look without a lock: about right. */
static u32 time_in(struct psi_group_cpu *times, int cpu, enum psi_states state)
{
	u32 time = READ_ONCE(times->times[state]);

	if (READ_ONCE(times->state_mask) & BIT(state))
		time += cpu_clock(cpu) - READ_ONCE(times->state_start);
	return time;
}

static u32 waited_on(struct psi_group_cpu *times, int cpu)
{
	return time_in(times, cpu, PSI_IO_SOME) + time_in(times, cpu, PSI_MEM_SOME) +
	       time_in(times, cpu, PSI_CPU_SOME);
}

/* Whether anything waited since the last time. With nothing that did, work changes no figure. */
static bool anything_waited(void)
{
	int cpu;

	for_each_online_cpu(cpu)
		if (waited_on(per_cpu_ptr(psi_system.pcpu, cpu), cpu) !=
		    READ_ONCE(per_cpu(found_of, cpu).waited))
			return true;
	return false;
}

/* Has `cpu` have worked for `ran` more. Linux adds to the same time under the same lock. */
static void add_work(int cpu, u32 ran)
{
	struct psi_group_cpu *times = per_cpu_ptr(psi_system.pcpu, cpu);
	struct rq *rq = cpu_rq(cpu);
	unsigned long flags;

	raw_spin_rq_lock_irqsave(rq, flags);
	WRITE_ONCE(times->times[PSI_NONIDLE], times->times[PSI_NONIDLE] + ran);
	raw_spin_rq_unlock_irqrestore(rq, flags);
	per_cpu(found_of, cpu).worked += ran;
}

/*
 * Gives what was counted of let-go threads since the last time to the processors, the idlest first:
 * a thread that computes stays on one. What no processor has room for is dropped: there the threads
 * had more of the host's processors than the guest has.
 */
static void add_what_ran(void)
{
	u64 now, passed, left = 0;
	int cpu;

	spin_lock(&found_lock);
	now = local_clock();
	passed = min_t(u64, now - found_at, LONGEST);
	found_at = now;
	for_each_possible_cpu(cpu) {
		struct psi_group_cpu *times = per_cpu_ptr(psi_system.pcpu, cpu);
		struct found *found = per_cpu_ptr(&found_of, cpu);
		u32 worked = time_in(times, cpu, PSI_NONIDLE);
		u64 ran = hosted_ran_on(cpu);
		u32 more = worked - found->worked;

		found->room = cpu_online(cpu) && more < passed ? passed - more : 0;
		found->worked = worked;
		WRITE_ONCE(found->waited, waited_on(times, cpu));
		left += ran - found->ran;
		found->ran = ran;
	}
	while (left) {
		struct found *most = NULL;
		int at = 0;
		u64 part;

		for_each_online_cpu(cpu) {
			struct found *found = per_cpu_ptr(&found_of, cpu);

			if (found->room && (!most || found->room > most->room)) {
				most = found;
				at = cpu;
			}
		}
		if (!most)
			break;
		part = min(left, most->room);
		most->room = 0;
		left -= part;
		add_work(at, part);
	}
	spin_unlock(&found_lock);
}

void hosted_look_pressure(void)
{
	if (!hosted_host->passes || static_branch_likely(&psi_disabled))
		return;
	if (anything_waited())
		hosted_look_all(NULL);
	add_what_ran();
}

/* A cgroup's own files are left as they are: of the first one's, it is all of the guest. */
int __real_psi_show(struct seq_file *file, struct psi_group *group, enum psi_res res);
int __wrap_psi_show(struct seq_file *file, struct psi_group *group, enum psi_res res);
int __wrap_psi_show(struct seq_file *file, struct psi_group *group, enum psi_res res)
{
	if (group == &psi_system)
		hosted_look_pressure();
	return __real_psi_show(file, group, res);
}

/*
 * The kernel's thread that watches for the pressure a program asked to be told of asks this each
 * time before it collects. It does so while something waits, as its timer has gone off and is
 * not set again; it asks at other moments too, at which there is nothing to do.
 */
bool __real_kthread_should_stop(void);
bool __wrap_kthread_should_stop(void);
bool __wrap_kthread_should_stop(void)
{
	bool stop = __real_kthread_should_stop();

	if (unlikely(current == rcu_access_pointer(psi_system.rtpoll_task)) && !stop &&
	    task_is_running(current) && atomic_read(&psi_system.rtpoll_scheduled) &&
	    !timer_pending(&psi_system.rtpoll_timer))
		hosted_look_pressure();
	return stop;
}

/* The work that keeps the averages, which Linux has go on while tasks change. */
static work_func_t averages;

static void look_and_average(struct work_struct *work)
{
	hosted_look_pressure();
	averages(work);
}

/* Linux ends that work's clock once only the work itself still runs, which it knows by its name. */
work_func_t __real_wq_worker_last_func(struct task_struct *task);
work_func_t __wrap_wq_worker_last_func(struct task_struct *task);
work_func_t __wrap_wq_worker_last_func(struct task_struct *task)
{
	work_func_t last = __real_wq_worker_last_func(task);

	return last == look_and_average ? averages : last;
}

static int __init look_before_averages(void)
{
	struct work_struct *work = &psi_system.avgs_work.work;

	if (!hosted_host->passes || static_branch_likely(&psi_disabled))
		return 0;
	averages = work->func;
	/* The work may be about to begin on another processor: either function is right for it. */
	smp_store_release(&work->func, look_and_average);
	return 0;
}
early_initcall(look_before_averages);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The time of a guest thread that the host let go (HOSTED_LEFT_AWAY). Its task sleeps while the
 * thread's code runs, so no tick finds the code and the scheduler counts nothing of it: a program
 * that only computes would seem to take no time. The host counts the thread's time, and the task
 * takes it over once the thread asks for something.
 *
 * A thread that asks for nothing would still seem to take none until then. So who is about to read a
 * time (kernel/look.c) counts what the threads concerned ran until now, in place of their tasks.
 * What was counted so is kept with the task, which counts only the rest as its thread is back.
 * Nothing of this is done, and no thread is disturbed, while nobody reads.
 */

#include <linux/cgroup.h>
#include <linux/kernel_stat.h>
#include <linux/percpu.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/sched/cputime.h>
#include <linux/sched/signal.h>

#include <asm/host.h>
#include <asm/pass.h>

#include "../../../kernel/sched/sched.h"

/* What was counted here on each processor, which had other things to do, or none, meanwhile. */
static DEFINE_PER_CPU(u64, ran_on);

u64 hosted_ran_on(int cpu)
{
	return READ_ONCE(per_cpu(ran_on, cpu));
}

/*
 * Counts of `task` what it was not counted of `own` and `host`, all that its thread ran since the
 * task waits for it. The caller holds the lock of the task's runqueue, and the task is the current
 * one or runs nowhere: nobody else adds to its time then, no tick either.
 */
static void count_rest(struct task_struct *task, u64 own, u64 host)
{
	u64 *counted = task->thread.counted;
	u64 before = counted[0] + counted[1];
	u64 both = own + host;

	if (both <= before)
		return;
	both -= before;
	/* The host may share out the same time in another way than before. All of it is right. */
	own = min(own > counted[0] ? own - counted[0] : 0, both);
	host = both - own;
	counted[0] += own;
	counted[1] += host;

	/*
	 * What the scheduler itself adds to when a task ran, under the same lock. Its place among
	 * the tasks that want a processor stays: it had none of them meanwhile.
	 */
	task->se.sum_exec_runtime += both;
	task->se.prev_sum_exec_runtime += both;
	account_group_exec_runtime(task, both);
	cgroup_account_cputime(task, both);
	if (own)
		account_user_time(task, own);
	if (host)
		account_system_index_time(task, host, CPUTIME_SYSTEM);
	hosted_limits_ran(task, both);
	__this_cpu_add(ran_on, both);
}

/* Whether a task waits for its thread, by what `absence` says. */
static bool is_away(unsigned long absence)
{
	return absence & 1;
}

void hosted_going_away(void)
{
	/* The task sleeps only after a barrier: who finds it asleep finds this, too. */
	WRITE_ONCE(current->thread.absence, current->thread.absence + 1);
}

void hosted_ran_away(u64 own, u64 host)
{
	struct thread_struct *thread = &current->thread;
	struct rq_flags flags;
	struct rq *rq;

	rq = task_rq_lock(current, &flags);
	/* Nobody else counts for this absence any more. */
	WRITE_ONCE(thread->absence, thread->absence + 1);
	count_rest(current, own, host);
	/* All of it: what somebody looked at meanwhile was not taken from anything then. */
	hosted_quota_ran(rq, own + host);
	thread->counted[0] = 0;
	thread->counted[1] = 0;
	task_rq_unlock(rq, current, &flags);
	hosted_limits_due();
}

/*
 * Counts what the thread of `task` ran until now, if the task waits for it. False when it does and
 * that was not possible, because the task runs just now: it is about to count by itself, or to wait.
 */
static bool look_at(struct task_struct *task)
{
	unsigned long absence = READ_ONCE(task->thread.absence);
	unsigned long ran[2];
	struct rq_flags flags;
	bool done = true;
	struct rq *rq;

	if (!is_away(absence))
		return true;
	hosted_host->guest_runs(task->thread.guest, ran);
	if (!ran[0] && !ran[1])
		return true;
	rq = task_rq_lock(task, &flags);
	/* Otherwise the task was back meanwhile, and what the host said was counted. */
	if (task->thread.absence == absence) {
		done = !task_on_cpu(rq, task);
		if (done)
			count_rest(task, ran[0], ran[1]);
	}
	task_rq_unlock(rq, task, &flags);
	return done;
}

/* Whether `task` is in the cgroup `within`, in the hierarchy that this one is of. */
static bool is_in(struct task_struct *task, struct cgroup *within)
{
#ifdef CONFIG_CGROUP_CPUACCT
	if (!cgroup_on_dfl(within))
		return cgroup_is_descendant(task_css(task, cpuacct_cgrp_id)->cgroup, within);
#endif
	return cgroup_is_descendant(task_dfl_cgroup(task), within);
}

/*
 * Counts what the threads of the process of `task` ran until now, those in `within` when that is not
 * NULL. In an RCU section.
 *
 * The host's clock of the process says at once whether any of them ran since they were counted last,
 * which most did not in a process that waits.
 */
static void look_in(struct task_struct *task, struct cgroup *within)
{
	struct task_struct *thread;
	bool all = true;
	u64 *looked;
	u64 now = 0;

	/* One that was reaped has no process to look at. */
	if (!pid_alive(task))
		return;
	looked = &READ_ONCE(task->group_leader)->thread.looked;
	for_each_thread(task, thread) {
		if (thread == current)
			continue;
		if (!is_away(READ_ONCE(thread->thread.absence))) {
			/* It may go, or its thread already did, before the clock is read. */
			if (READ_ONCE(thread->__state) == TASK_RUNNING)
				all = false;
			continue;
		}
		if (within && !is_in(thread, within)) {
			all = false;
			continue;
		}
		if (!now) {
			now = hosted_host->guest_clock(thread->thread.guest);
			if (now && now == READ_ONCE(*looked))
				return;
		}
		if (!look_at(thread))
			all = false;
	}
	/* The clock was read before the threads: what they ran after it is found the next time. */
	if (all && now)
		WRITE_ONCE(*looked, now);
}

void hosted_look_thread(struct task_struct *task)
{
	if (!hosted_host->passes || task == current)
		return;
	rcu_read_lock();
	look_at(task);
	rcu_read_unlock();
}

void hosted_look_process(struct task_struct *task)
{
	if (!hosted_host->passes)
		return;
	rcu_read_lock();
	look_in(task, NULL);
	rcu_read_unlock();
}

void hosted_look_all(struct cgroup *within)
{
	struct task_struct *task;

	if (!hosted_host->passes)
		return;
	rcu_read_lock();
	for_each_process(task)
		look_in(task, within);
	rcu_read_unlock();
}

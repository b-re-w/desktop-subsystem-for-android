// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The share of the processors that a cgroup may use (cpu.max, cfs_quota_us) where the host lets guest
 * threads go (HOSTED_LEFT_AWAY).
 *
 * Linux takes what a task runs from what its cgroups have left as it ticks, on the task that runs,
 * and a cgroup that has nothing left waits for its next period. A thread that was let go has no task
 * that runs, so it would take nothing, and never wait. So what it ran is taken once its task has it
 * back, and Linux finds what is owed as it looks next. The thread is back in time because the host is
 * asked to ring (kernel/limits.c) when its process ran for as long as a tick, which is how often
 * Linux looks.
 *
 * Nothing is asked of the host for a task whose cgroups may use all there is.
 */

#include <linux/cgroup.h>
#include <linux/init.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/pass.h>

#include "../../../kernel/sched/sched.h"

/* Whether what `task` runs is taken from anything. Its cgroups stay until the caller is done. */
static bool has_quota(const struct task_struct *task)
{
	const struct sched_entity *at;

	if (task->sched_class != &fair_sched_class)
		return false;
	for (at = &task->se; at; at = READ_ONCE(at->parent))
		if (READ_ONCE(cfs_rq_of(at)->runtime_enabled))
			return true;
	return false;
}

bool hosted_quota(void)
{
	bool has;

	if (!hosted_host->passes)
		return false;
	rcu_read_lock();
	has = has_quota(current);
	rcu_read_unlock();
	return has;
}

void hosted_quota_ran(struct rq *rq, u64 ran)
{
	struct sched_entity *at;
	bool owes = false;

	lockdep_assert_rq_held(rq);
	if (current->sched_class != &fair_sched_class)
		return;
	for (at = &current->se; at; at = at->parent) {
		struct cfs_rq *queue = cfs_rq_of(at);

		if (!queue->runtime_enabled)
			continue;
		queue->runtime_remaining -= ran;
		owes |= queue->runtime_remaining <= 0;
	}
	/* The scheduler gives the cgroup more, or has the task wait before it runs its code again. */
	if (owes)
		resched_curr(rq);
}

static bool may_have_quota(struct cgroup_subsys_state *css)
{
	for (; css; css = css->parent)
		if (container_of(css, struct task_group, css)->cfs_bandwidth.quota != RUNTIME_INF)
			return true;
	return false;
}

/* The tasks of `css` and of those below it that are away know nothing of a quota set just now. */
static void quota_set(struct cgroup_subsys_state *css)
{
	struct cgroup_subsys_state *at;
	struct css_task_iter tasks;
	struct task_struct *task;

	if (!may_have_quota(css))
		return;
	rcu_read_lock();
	css_for_each_descendant_pre(at, css) {
		css_task_iter_start(at, 0, &tasks);
		while ((task = css_task_iter_next(&tasks)))
			hosted_limits_call_back(task);
		css_task_iter_end(&tasks);
	}
	rcu_read_unlock();
}

/* What Linux itself calls through its lists, when a quota is set and when a task gets another. */
static ssize_t (*write_max)(struct kernfs_open_file *file, char *text, size_t length, loff_t at);
static int (*write_quota)(struct cgroup_subsys_state *css, struct cftype *file, s64 quota);
static void (*attach)(struct cgroup_taskset *tasks);

static ssize_t max_written(struct kernfs_open_file *file, char *text, size_t length, loff_t at)
{
	ssize_t written = write_max(file, text, length, at);

	if (written >= 0)
		quota_set(of_css(file));
	return written;
}

static int quota_written(struct cgroup_subsys_state *css, struct cftype *file, s64 quota)
{
	int error = write_quota(css, file, quota);

	if (!error)
		quota_set(css);
	return error;
}

static void attached(struct cgroup_taskset *tasks)
{
	struct cgroup_subsys_state *css;
	struct task_struct *task;

	attach(tasks);
	cgroup_taskset_for_each(task, css, tasks)
		if (may_have_quota(css))
			hosted_limits_call_back(task);
}

/* No program runs yet that could set one. */
static int __init quota_start(void)
{
	struct cftype *file;

	if (!hosted_host->passes)
		return 0;
	for (file = cpu_cgrp_subsys.dfl_cftypes; file->name[0]; file++) {
		if (strcmp(file->name, "max") || !file->write)
			continue;
		write_max = file->write;
		file->write = max_written;
	}
	for (file = cpu_cgrp_subsys.legacy_cftypes; file->name[0]; file++) {
		if (strcmp(file->name, "cfs_quota_us") || !file->write_s64)
			continue;
		write_quota = file->write_s64;
		file->write_s64 = quota_written;
	}
	attach = cpu_cgrp_subsys.attach;
	cpu_cgrp_subsys.attach = attached;
	if (!write_max || !write_quota || !attach)
		panic("hosted: a quota of processor time is set in a way that is not known here");
	return 0;
}
early_initcall(quota_start);

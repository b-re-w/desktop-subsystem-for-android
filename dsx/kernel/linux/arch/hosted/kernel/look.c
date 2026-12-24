// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Who reads a time that tasks ran, where the host lets guest threads go (HOSTED_LEFT_AWAY). What
 * such a thread ran is counted once it asks for something, so what it ran since its last call would
 * be missing from what is read. Each reader comes here first (--wrap in the Makefile), and what the
 * threads it reads of ran until now is counted (kernel/ran.c).
 *
 * The processors had nothing to do, or something else, while the host ran such a thread. So the time
 * counted for it is taken from what they were idle: otherwise the times in /proc/stat would add up
 * to more than has passed, and a guest whose threads all compute would seem half idle.
 */

#include <linux/cgroup.h>
#include <linux/cpumask.h>
#include <linux/dcache.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/kernel_stat.h>
#include <linux/magic.h>
#include <linux/percpu.h>
#include <linux/pid.h>
#include <linux/posix-timers.h>
#include <linux/rcupdate.h>
#include <linux/resource.h>
#include <linux/sched.h>
#include <linux/sched/debug.h>
#include <linux/sched/signal.h>
#include <linux/seq_file.h>
#include <linux/spinlock.h>
#include <linux/string.h>
#include <linux/syscalls.h>
#include <linux/taskstats.h>
#include <linux/tick.h>
#include <linux/time.h>
#include <net/genetlink.h>

#include <asm/host.h>
#include <asm/pass.h>

#include "../../../fs/proc/internal.h"

/* Before the current process's own time is read: with one thread, that is the one that asks. */
static void look_here(void)
{
	if (!thread_group_empty(current))
		hosted_look_process(current);
}

/* The system calls that read a time. */

long __real_sys_clock_gettime(clockid_t clock, struct __kernel_timespec __user *time);
long __wrap_sys_clock_gettime(clockid_t clock, struct __kernel_timespec __user *time);
long __wrap_sys_clock_gettime(clockid_t clock, struct __kernel_timespec __user *time)
{
	if (clock == CLOCK_PROCESS_CPUTIME_ID) {
		look_here();
	} else if (hosted_host->passes && hosted_is_cpu_clock(clock)) {
		pid_t of = CPUCLOCK_PID(clock);
		struct task_struct *task;

		rcu_read_lock();
		task = of ? find_task_by_vpid(of) : current;
		if (task && CPUCLOCK_PERTHREAD(clock))
			hosted_look_thread(task);
		else if (task)
			hosted_look_process(task);
		rcu_read_unlock();
	}
	return __real_sys_clock_gettime(clock, time);
}

long __real_sys_getrusage(int who, struct rusage __user *usage);
long __wrap_sys_getrusage(int who, struct rusage __user *usage);
long __wrap_sys_getrusage(int who, struct rusage __user *usage)
{
	if (who == RUSAGE_SELF)
		look_here();
	return __real_sys_getrusage(who, usage);
}

long __real_sys_times(struct tms __user *times);
long __wrap_sys_times(struct tms __user *times);
long __wrap_sys_times(struct tms __user *times)
{
	look_here();
	return __real_sys_times(times);
}

long __real_sys_getitimer(int which, struct __kernel_old_itimerval __user *value);
long __wrap_sys_getitimer(int which, struct __kernel_old_itimerval __user *value);
long __wrap_sys_getitimer(int which, struct __kernel_old_itimerval __user *value)
{
	if (which == ITIMER_PROF || which == ITIMER_VIRTUAL)
		look_here();
	return __real_sys_getitimer(which, value);
}

#ifdef CONFIG_PROC_FS

/*
 * How long a processor was idle, and how much of that is taken for the threads the host ran. Both
 * are of two kinds: with a task that waits for a disk, or without. In microseconds, as Linux gives
 * them, but for what is left to take.
 */
struct idle {
	u64 last[2];
	u64 grown[2];
	u64 taken[2];
	/* What was counted of such threads on this processor when that was last looked at. */
	u64 seen;
};

static DEFINE_PER_CPU(struct idle, idle_of);
static DEFINE_SPINLOCK(idle_lock);

u64 __real_get_cpu_idle_time_us(int cpu, u64 *updated);
u64 __wrap_get_cpu_idle_time_us(int cpu, u64 *updated);
u64 __real_get_cpu_iowait_time_us(int cpu, u64 *updated);
u64 __wrap_get_cpu_iowait_time_us(int cpu, u64 *updated);

/* What Linux says that `cpu` was idle, never less than it did before. Under idle_lock. */
static u64 idle_until_now(int cpu, int kind)
{
	struct idle *idle = per_cpu_ptr(&idle_of, cpu);
	u64 now = kind ? __real_get_cpu_iowait_time_us(cpu, NULL) :
			 __real_get_cpu_idle_time_us(cpu, NULL);

	/* Its ticks never stop: they count then. */
	if (now == -1ULL)
		now = kcpustat_cpu(cpu).cpustat[kind ? CPUTIME_IOWAIT : CPUTIME_IDLE] / NSEC_PER_USEC;
	return max(now, idle->last[kind]);
}

/* Takes up to `owed` nanoseconds from what `cpu` was idle since the last time. What is left. */
static u64 take(struct idle *idle, u64 owed)
{
	int kind;

	for (kind = 0; kind < ARRAY_SIZE(idle->grown); kind++) {
		u64 part = min(owed / NSEC_PER_USEC, idle->grown[kind]);

		idle->grown[kind] -= part;
		idle->taken[kind] += part;
		owed -= part * NSEC_PER_USEC;
	}
	return owed;
}

/*
 * Takes what was counted of let-go threads since the last time from what the processors were idle
 * since then: first from the one it was counted on. More than all of them were idle is time that
 * the threads had beside busy processors, on other ones of the host's: nothing is taken for it.
 */
static void settle_idle(void)
{
	u64 left = 0;
	int cpu, kind;

	spin_lock(&idle_lock);
	for_each_possible_cpu(cpu) {
		struct idle *idle = per_cpu_ptr(&idle_of, cpu);
		u64 ran = hosted_ran_on(cpu);

		for (kind = 0; kind < ARRAY_SIZE(idle->grown); kind++) {
			/* Of one that is off, Linux reads another count, from which nothing is taken. */
			u64 now = cpu_online(cpu) ? idle_until_now(cpu, kind) :
						    idle->last[kind];

			idle->grown[kind] = now - idle->last[kind];
			idle->last[kind] = now;
		}
		left += take(idle, ran - idle->seen);
		idle->seen = ran;
	}
	for_each_possible_cpu(cpu)
		left = take(per_cpu_ptr(&idle_of, cpu), left);
	spin_unlock(&idle_lock);
}

/*
 * As it was when it was last settled, not now: what a reader was told is never taken any more, so
 * the next one does not find less.
 */
static u64 idle_shown(int cpu, int kind)
{
	struct idle *idle = per_cpu_ptr(&idle_of, cpu);
	u64 shown;

	spin_lock(&idle_lock);
	shown = idle->last[kind] - idle->taken[kind];
	spin_unlock(&idle_lock);
	return shown;
}

/* In this kernel only /proc/stat and /proc/uptime ask for these, which settle first (below). */
u64 __wrap_get_cpu_idle_time_us(int cpu, u64 *updated)
{
	return hosted_host->passes ? idle_shown(cpu, 0) :
				     __real_get_cpu_idle_time_us(cpu, updated);
}

u64 __wrap_get_cpu_iowait_time_us(int cpu, u64 *updated)
{
	return hosted_host->passes ? idle_shown(cpu, 1) :
				     __real_get_cpu_iowait_time_us(cpu, updated);
}

/* The files of /proc that show a time by a function that no other file of Linux's can name. */

typedef int (*show_t)(struct seq_file *file, void *at);

enum { SCHEDSTAT, STAT, UPTIME, UIDS, PRESSURE_IO, PRESSURE_MEMORY, PRESSURE_CPU, SHOWN };

/* What shows each of them. It is the same function whenever one is opened. */
static show_t shows[SHOWN];

static int show_schedstat(struct seq_file *file, void *at)
{
	struct task_struct *task = get_pid_task(proc_pid(file->private), PIDTYPE_PID);

	if (task) {
		hosted_look_thread(task);
		put_task_struct(task);
	}
	return READ_ONCE(shows[SCHEDSTAT])(file, at);
}

static int show_stat(struct seq_file *file, void *at)
{
	hosted_look_all(NULL);
	settle_idle();
	return READ_ONCE(shows[STAT])(file, at);
}

static int show_uptime(struct seq_file *file, void *at)
{
	hosted_look_all(NULL);
	settle_idle();
	return READ_ONCE(shows[UPTIME])(file, at);
}

static int show_uids(struct seq_file *file, void *at)
{
	hosted_look_all(NULL);
	return READ_ONCE(shows[UIDS])(file, at);
}

static int show_pressure_io(struct seq_file *file, void *at)
{
	hosted_look_pressure();
	return READ_ONCE(shows[PRESSURE_IO])(file, at);
}

static int show_pressure_memory(struct seq_file *file, void *at)
{
	hosted_look_pressure();
	return READ_ONCE(shows[PRESSURE_MEMORY])(file, at);
}

static int show_pressure_cpu(struct seq_file *file, void *at)
{
	hosted_look_pressure();
	return READ_ONCE(shows[PRESSURE_CPU])(file, at);
}

/* What is to show the file that is opened with `show` and `data`. */
static show_t show_of(struct file *file, show_t show, void *data)
{
	static const show_t ours[SHOWN] = {
		[SCHEDSTAT] = show_schedstat,
		[STAT] = show_stat,
		[UPTIME] = show_uptime,
		[UIDS] = show_uids,
		[PRESSURE_IO] = show_pressure_io,
		[PRESSURE_MEMORY] = show_pressure_memory,
		[PRESSURE_CPU] = show_pressure_cpu,
	};
	const struct dentry *entry = file->f_path.dentry;
	const char *name = entry->d_name.name;
	int which;

	if (!hosted_host->passes || !show || file_inode(file)->i_sb->s_magic != PROC_SUPER_MAGIC)
		return show;
	/* A file of a task has its inode as what it is of. */
	if (data == file_inode(file)) {
		if (strcmp(name, "schedstat"))
			return show;
		which = SCHEDSTAT;
	} else if (IS_ROOT(entry->d_parent)) {
		if (!strcmp(name, "stat"))
			which = STAT;
		else if (!strcmp(name, "uptime"))
			which = UPTIME;
		else
			return show;
	} else if (!strcmp(name, "show_uid_stat") &&
		   !strcmp(entry->d_parent->d_name.name, "uid_cputime")) {
		which = UIDS;
	} else if (!strcmp(entry->d_parent->d_name.name, "pressure") &&
		   IS_ROOT(entry->d_parent->d_parent)) {
		if (!strcmp(name, "io"))
			which = PRESSURE_IO;
		else if (!strcmp(name, "memory"))
			which = PRESSURE_MEMORY;
		else if (!strcmp(name, "cpu"))
			which = PRESSURE_CPU;
		else
			return show;
	} else {
		return show;
	}
	/*
	 * single_open_size() opens by single_open(), whose call from there is wrapped, too: what comes
	 * the second time is ours already, and would be what it calls itself.
	 */
	if (show != ours[which])
		WRITE_ONCE(shows[which], show);
	return ours[which];
}

int __real_single_open(struct file *file, show_t show, void *data);
int __wrap_single_open(struct file *file, show_t show, void *data);
int __wrap_single_open(struct file *file, show_t show, void *data)
{
	return __real_single_open(file, show_of(file, show, data), data);
}

int __real_single_open_size(struct file *file, show_t show, void *data, size_t size);
int __wrap_single_open_size(struct file *file, show_t show, void *data, size_t size);
int __wrap_single_open_size(struct file *file, show_t show, void *data, size_t size)
{
	return __real_single_open_size(file, show_of(file, show, data), data, size);
}

/* Those with a function of their own: of a thread, of a process, and what the scheduler has of it. */

int __real_proc_tid_stat(struct seq_file *file, struct pid_namespace *ns, struct pid *pid,
			 struct task_struct *task);
int __wrap_proc_tid_stat(struct seq_file *file, struct pid_namespace *ns, struct pid *pid,
			 struct task_struct *task);
int __wrap_proc_tid_stat(struct seq_file *file, struct pid_namespace *ns, struct pid *pid,
			 struct task_struct *task)
{
	hosted_look_thread(task);
	return __real_proc_tid_stat(file, ns, pid, task);
}

int __real_proc_tgid_stat(struct seq_file *file, struct pid_namespace *ns, struct pid *pid,
			  struct task_struct *task);
int __wrap_proc_tgid_stat(struct seq_file *file, struct pid_namespace *ns, struct pid *pid,
			  struct task_struct *task);
int __wrap_proc_tgid_stat(struct seq_file *file, struct pid_namespace *ns, struct pid *pid,
			  struct task_struct *task)
{
	hosted_look_process(task);
	return __real_proc_tgid_stat(file, ns, pid, task);
}

void __real_proc_sched_show_task(struct task_struct *task, struct pid_namespace *ns,
				 struct seq_file *file);
void __wrap_proc_sched_show_task(struct task_struct *task, struct pid_namespace *ns,
				 struct seq_file *file);
void __wrap_proc_sched_show_task(struct task_struct *task, struct pid_namespace *ns,
				 struct seq_file *file)
{
	hosted_look_thread(task);
	__real_proc_sched_show_task(task, ns, file);
}

#endif /* CONFIG_PROC_FS */

#ifdef CONFIG_CGROUPS

/* cpu.stat of a cgroup. The first one's is that of all processors. */
void __real_cgroup_base_stat_cputime_show(struct seq_file *file);
void __wrap_cgroup_base_stat_cputime_show(struct seq_file *file);
void __wrap_cgroup_base_stat_cputime_show(struct seq_file *file)
{
	struct cgroup *cgroup = seq_css(file)->cgroup;

	hosted_look_all(cgroup_parent(cgroup) ? cgroup : NULL);
	__real_cgroup_base_stat_cputime_show(file);
}

#endif

#ifdef CONFIG_CGROUP_CPUACCT

/* The files of the cpuacct controller by their place in its list, as Linux reads them. */
#define FILES 16
static u64 (*read_numbers[FILES])(struct cgroup_subsys_state *css, struct cftype *file);
static int (*show_texts[FILES])(struct seq_file *file, void *at);

static u64 read_number(struct cgroup_subsys_state *css, struct cftype *file)
{
	hosted_look_all(css->cgroup);
	return read_numbers[file - cpuacct_cgrp_subsys.legacy_cftypes](css, file);
}

static int show_text(struct seq_file *file, void *at)
{
	hosted_look_all(seq_css(file)->cgroup);
	return show_texts[seq_cft(file) - cpuacct_cgrp_subsys.legacy_cftypes](file, at);
}

/* Linux calls through the list each time a file is read. Nothing can read one yet. */
static int __init take_cpuacct_files(void)
{
	struct cftype *files = cpuacct_cgrp_subsys.legacy_cftypes;
	int at;

	if (!hosted_host->passes)
		return 0;
	for (at = 0; files[at].name[0]; at++) {
		if (WARN_ON(at == FILES))
			break;
		if (files[at].read_u64) {
			read_numbers[at] = files[at].read_u64;
			files[at].read_u64 = read_number;
		}
		if (files[at].seq_show) {
			show_texts[at] = files[at].seq_show;
			files[at].seq_show = show_text;
		}
	}
	return 0;
}
early_initcall(take_cpuacct_files);

#endif

#ifdef CONFIG_TASKSTATS

/* A program asked for the figures of a task or a process, by a message. */
static int look_for_taskstats(const struct genl_split_ops *ops, struct sk_buff *skb,
			      struct genl_info *info)
{
	struct nlattr *thread, *process;
	struct task_struct *task;

	if (!info->attrs || info->genlhdr->cmd != TASKSTATS_CMD_GET)
		return 0;
	thread = info->attrs[TASKSTATS_CMD_ATTR_PID];
	process = info->attrs[TASKSTATS_CMD_ATTR_TGID];
	if (!thread && !process)
		return 0;
	rcu_read_lock();
	task = find_task_by_vpid(nla_get_u32(thread ? thread : process));
	if (task && thread)
		hosted_look_thread(task);
	else if (task)
		hosted_look_process(task);
	rcu_read_unlock();
	return 0;
}

int __real_genl_register_family(struct genl_family *family);
int __wrap_genl_register_family(struct genl_family *family);
int __wrap_genl_register_family(struct genl_family *family)
{
	/* It has no such function itself. */
	if (hosted_host->passes && !strcmp(family->name, TASKSTATS_GENL_NAME) &&
	    !WARN_ON(family->pre_doit))
		family->pre_doit = look_for_taskstats;
	return __real_genl_register_family(family);
}

#endif

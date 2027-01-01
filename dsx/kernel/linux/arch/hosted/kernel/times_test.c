// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * When each thing happened to the tasks of a short run, one after the other, for a kernel made to be measured
 * (CONFIG_HOSTED_TEST_SPENT). Sums say what a call cost. They do not say what anybody waited for it, as threads
 * work side by side: that takes the moments.
 *
 *   echo 1 > /proc/hosted_times; runc --version; echo 0 > /proc/hosted_times; cat /proc/hosted_times
 *
 * Each line is a moment, in counts of the processor's counter since the first, or - where the compartment does not
 * know how its own goes with the host's (the line's place among the others is right):
 *
 *   # frequency, lines that had no room
 *   1234 17 enter 202 128 1 88	(moment, thread, what, the call's number, two arguments, and when the program
 *				 began to run after the thread was out of its compartment, or 0)
 *   1300 17 waking 21		(17 wakes 21)
 *   1310 17 switch 0 1		(the processor goes on with 0, and what state 17 is in)
 *
 * The lines are in the kernel's memory, which the kernel's code in every compartment writes too. Nothing is taken for
 * them before they are asked for, and all of it is given back with the next 0 that finds nothing recorded.
 */

#include <linux/atomic.h>
#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/mutex.h>
#include <linux/printk.h>
#include <linux/proc_fs.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/seq_file.h>
#include <linux/uaccess.h>

#include <trace/events/sched.h>

#include <asm/door.h>
#include <asm/host.h>
#include <asm/spent.h>
#include <asm/syscall.h>

#ifdef CONFIG_HOSTED_TEST_SPENT

struct moment {
	u64 at;
	int pid;
	int what;
	unsigned long words[4];
};

/* 1.5 MiB. A run of runc has some thousand calls, and docker run of some ten processes still has room. */
#define PARTS		24
#define PART_ORDER	4
#define IN_PART		((PAGE_SIZE << PART_ORDER) / sizeof(struct moment))
#define ROOM		(PARTS * IN_PART)

static struct moment *parts[PARTS];
static atomic_t taken;
/* Whoever finds it true is done with its line before the lines are read or go: each has interrupts off for it. */
static bool records;
static DEFINE_MUTEX(asked);

static const char *const names[HOSTED_MOMENTS] = {
	[HOSTED_MOMENT_ENTER]	= "enter",
	[HOSTED_MOMENT_RETURN]	= "return",
	[HOSTED_MOMENT_LEAVE]	= "leave",
	[HOSTED_MOMENT_STOP]	= "stop",
	[HOSTED_MOMENT_BEGIN]	= "begin",
	[HOSTED_MOMENT_END]	= "end",
	[HOSTED_MOMENT_STEP]	= "step",
	[HOSTED_MOMENT_MADE]	= "made",
	[HOSTED_MOMENT_EXEC]	= "exec",
	[HOSTED_MOMENT_EXIT]	= "exit",
	[HOSTED_MOMENT_WAKING]	= "waking",
	[HOSTED_MOMENT_SWITCH]	= "switch",
};

void hosted_moment(enum hosted_moment what, unsigned long first, unsigned long second, unsigned long third,
		   unsigned long fourth)
{
	struct moment *moment;
	unsigned long flags;
	unsigned int at;

	if (likely(!READ_ONCE(records)))
		return;
	local_irq_save(flags);
	/* As it was stopped since, whoever reads the lines may have seen everybody done. */
	if (READ_ONCE(records)) {
		at = atomic_inc_return(&taken) - 1;
		if (at < ROOM) {
			moment = &parts[at / IN_PART][at % IN_PART];
			moment->at = hosted_spent_counter();
			moment->pid = current->pid;
			moment->words[0] = first;
			moment->words[1] = second;
			moment->words[2] = third;
			moment->words[3] = fourth;
			/* One that is read before this is no moment yet. */
			smp_store_release(&moment->what, what + 1);
		}
	}
	local_irq_restore(flags);
}

void hosted_moment_call(enum hosted_moment what, long number, unsigned long since)
{
	unsigned long arguments[6] = {};

	if (likely(!READ_ONCE(records)))
		return;
	if (number >= 0)
		syscall_get_arguments(current, &current->thread.regs, arguments);
	hosted_moment(what, number, arguments[0], arguments[1], since);
}

static void waking(void *data, struct task_struct *task)
{
	hosted_moment(HOSTED_MOMENT_WAKING, task->pid, 0, 0, 0);
}

static void switched(void *data, bool preempt, struct task_struct *from, struct task_struct *to,
		     unsigned int state)
{
	hosted_moment(HOSTED_MOMENT_SWITCH, to->pid, state, preempt, 0);
}

static void made(void *data, struct task_struct *maker, struct task_struct *task)
{
	hosted_moment(HOSTED_MOMENT_MADE, task->pid, task->tgid, 0, 0);
}

static void runs_program(void *data, struct task_struct *task, pid_t old, struct linux_binprm *program)
{
	hosted_moment(HOSTED_MOMENT_EXEC, old, 0, 0, 0);
}

static void ends(void *data, struct task_struct *task, bool group_dead)
{
	hosted_moment(HOSTED_MOMENT_EXIT, group_dead, 0, 0, 0);
}

static void stops(void)
{
	WRITE_ONCE(records, false);
	/* Every line is written with interrupts off. */
	synchronize_rcu();
}

static void forgets(void)
{
	unsigned int part;

	for (part = 0; part < PARTS; part++) {
		free_pages((unsigned long)parts[part], PART_ORDER);
		parts[part] = NULL;
	}
	atomic_set(&taken, 0);
}

static int begins(void)
{
	unsigned int part;

	stops();
	forgets();
	for (part = 0; part < PARTS; part++) {
		parts[part] = (void *)__get_free_pages(GFP_KERNEL | __GFP_ZERO | __GFP_NOWARN, PART_ORDER);
		if (!parts[part]) {
			forgets();
			return -ENOMEM;
		}
	}
	/* The places are there for who sees this. */
	smp_store_release(&records, true);
	return 0;
}

static void *line_at(struct seq_file *file, loff_t *at)
{
	return *at <= min_t(unsigned int, atomic_read(&taken), ROOM) ? at : NULL;
}

static void *lines_begin(struct seq_file *file, loff_t *at)
{
	mutex_lock(&asked);
	return records ? NULL : line_at(file, at);
}

static void *lines_next(struct seq_file *file, void *line, loff_t *at)
{
	++*at;
	return line_at(file, at);
}

static void lines_end(struct seq_file *file, void *line)
{
	mutex_unlock(&asked);
}

/* The first moment that is known. */
static u64 first_known(void)
{
	unsigned int at;

	for (at = 0; at < min_t(unsigned int, atomic_read(&taken), ROOM); at++)
		if (parts[at / IN_PART][at % IN_PART].at)
			return parts[at / IN_PART][at % IN_PART].at;
	return 0;
}

static int lines_show(struct seq_file *file, void *line)
{
	static u64 first;
	unsigned int at = *(loff_t *)line, all = atomic_read(&taken);
	const struct moment *moment;
	u64 since;

	if (!at) {
		first = first_known();
		seq_printf(file, "# %lu %u\n", hosted_host->counter_frequency, all > ROOM ? all - ROOM : 0);
		return 0;
	}
	at--;
	moment = &parts[at / IN_PART][at % IN_PART];
	if (!moment->what)
		return 0;
	if (moment->at)
		seq_printf(file, "%lld", (s64)(moment->at - first));
	else
		seq_putc(file, '-');
	seq_printf(file, " %d %s %ld %lu %lu", moment->pid, names[moment->what - 1], (long)moment->words[0],
		   moment->words[1], moment->words[2]);
	since = moment->words[3];
	seq_printf(file, " %lld\n", since ? (s64)(since - first) : 0);
	return 0;
}

static const struct seq_operations lines = {
	.start	= lines_begin,
	.next	= lines_next,
	.stop	= lines_end,
	.show	= lines_show,
};

static int times_open(struct inode *inode, struct file *file)
{
	return seq_open(file, &lines);
}

static ssize_t times_write(struct file *file, const char __user *from, size_t length, loff_t *at)
{
	bool wanted;
	int error = kstrtobool_from_user(from, length, &wanted);

	if (error)
		return error;
	mutex_lock(&asked);
	if (wanted) {
		error = begins();
	} else if (records) {
		stops();
	} else {
		forgets();
	}
	mutex_unlock(&asked);
	return error ?: length;
}

static const struct proc_ops times_ops = {
	.proc_open	= times_open,
	.proc_read	= seq_read,
	.proc_write	= times_write,
	.proc_lseek	= seq_lseek,
	.proc_release	= seq_release,
};

static int __init times_init(void)
{
	int error = register_trace_sched_waking(waking, NULL) ?:
		    register_trace_sched_switch(switched, NULL) ?:
		    register_trace_sched_process_fork(made, NULL) ?:
		    register_trace_sched_process_exec(runs_program, NULL) ?:
		    register_trace_sched_process_exit(ends, NULL);

	if (error) {
		pr_err("hosted_times: nothing is recorded: %d\n", error);
		return error;
	}
	return proc_create("hosted_times", 0600, NULL, &times_ops) ? 0 : -ENOMEM;
}
late_initcall(times_init);
#endif

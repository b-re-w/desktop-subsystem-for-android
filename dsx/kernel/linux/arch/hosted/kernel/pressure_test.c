// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A wait for memory that a program can ask for, in a kernel made to be tested: who writes to
 * /proc/hosted_stall waits a second as a task does that the kernel holds back for want of memory.
 *
 * No program can bring such a wait about by itself here. The sleep of one that is past its
 * cgroup's memory.high is no pressure in Android's kernel: only a module of a phone's maker has it
 * counted (trace_android_vh_mem_cgroup_handle_over_high). Reclaim works and does not sleep.
 */

#include <linux/fs.h>
#include <linux/init.h>
#include <linux/proc_fs.h>
#include <linux/psi.h>
#include <linux/sched.h>

static ssize_t stall(struct file *file, const char __user *from, size_t length, loff_t *at)
{
	unsigned long flags;

	psi_memstall_enter(&flags);
	schedule_timeout_killable(HZ);
	psi_memstall_leave(&flags);
	return length;
}

static const struct proc_ops stall_ops = {
	.proc_write	= stall,
	.proc_lseek	= noop_llseek,
};

static int __init stall_init(void)
{
	return proc_create("hosted_stall", 0200, NULL, &stall_ops) ? 0 : -ENOMEM;
}
late_initcall(stall_init);

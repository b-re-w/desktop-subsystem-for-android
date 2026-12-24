// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host has every program of the guest rest, and go on: the kernel's own freezer of control
 * groups, asked for each group at the top. A group the guest froze itself keeps its own word, so
 * what it froze stays so when the host has the rest go on.
 *
 * Programs in no group (init) and the kernel's own threads are not frozen: init only waits for its
 * children, and the kernel has to hear the host.
 */

#include <linux/cgroup.h>
#include <linux/printk.h>
#include <linux/workqueue.h>

#include <asm/host.h>

static void hosted_freeze_groups(struct work_struct *work)
{
	struct cgroup_subsys_state *child;
	unsigned int groups = 0;
	bool freeze;

	cgroup_lock();
	/* Read under the lock, so the last of two that were asked is the one that holds. */
	freeze = hosted_host->frozen() != 0;
	css_for_each_child(child, &cgrp_dfl_root.cgrp.self) {
		if (!(child->flags & CSS_ONLINE))
			continue;
		cgroup_freeze(child->cgroup, freeze);
		groups++;
	}
	cgroup_unlock();
	/* The host's test of it waits for these words. */
	pr_info("hosted: the host %s %u groups of programs\n", freeze ? "froze" : "let go on",
		groups);
}
static DECLARE_WORK(hosted_freeze_work, hosted_freeze_groups);

/* The host asks for it from an interrupt (HOSTED_IRQ_FREEZE), and the freezer sleeps. */
void hosted_freeze_interrupt(void)
{
	schedule_work(&hosted_freeze_work);
}

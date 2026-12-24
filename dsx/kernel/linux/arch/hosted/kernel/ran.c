// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The time of a guest thread that the host let go (HOSTED_LEFT_AWAY). Its task sleeps while the
 * thread's code runs, so no tick finds the code and the scheduler counts nothing of it: a program
 * that only computes would seem to take no time. The host counts the thread's time, and the task
 * takes it over once the thread asks for something.
 */

#include <linux/cgroup.h>
#include <linux/irqflags.h>
#include <linux/kernel_stat.h>
#include <linux/sched.h>
#include <linux/sched/cputime.h>

#include <asm/pass.h>

#include "../../../kernel/sched/sched.h"

void hosted_ran_away(u64 own, u64 host)
{
	u64 both = own + host;
	struct rq_flags flags;
	struct rq *rq;

	if (!both)
		return;
	/*
	 * What the scheduler itself adds to when a task ran, under the same lock. Its place among
	 * the tasks that want a processor stays: it had none of them meanwhile.
	 */
	rq = task_rq_lock(current, &flags);
	current->se.sum_exec_runtime += both;
	current->se.prev_sum_exec_runtime += both;
	task_rq_unlock(rq, current, &flags);

	/* As from a tick, which has interrupts off. */
	local_irq_disable();
	account_group_exec_runtime(current, both);
	cgroup_account_cputime(current, both);
	if (own)
		account_user_time(current, own);
	if (host)
		account_system_index_time(current, host, CPUTIME_SYSTEM);
	hosted_limits_ran(both);
	local_irq_enable();
}

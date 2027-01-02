// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * x_fr23_only_a_wait_that_ends_by_itself_is_no_rest
 *
 * As many threads sleep as nothing else here has: in a wait as for a disk they count as work that goes on
 * (kernel/rests.c), and in one that may last they do not.
 */

#include <linux/completion.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/sched/task.h>
#include <linux/wait.h>

#include <asm/mmu_context.h>

#define SLEEPERS	64

static DECLARE_WAIT_QUEUE_HEAD(sleeping);
static bool over;

static int sleeps(void *lasts)
{
	if (lasts)
		wait_event_idle(sleeping, READ_ONCE(over));
	else
		wait_event(sleeping, READ_ONCE(over));
	return 0;
}

/* How many are counted while all of them sleep, or an error. */
static long __init counted(bool lasts)
{
	static struct task_struct *them[SLEEPERS] __initdata;
	unsigned int state = lasts ? TASK_IDLE : TASK_UNINTERRUPTIBLE;
	long count = 0;
	int made, at;

	WRITE_ONCE(over, false);
	for (made = 0; made < SLEEPERS; made++) {
		them[made] = kthread_create(sleeps, lasts ? &over : NULL, "rests/%d", made);
		if (IS_ERR(them[made])) {
			count = PTR_ERR(them[made]);
			break;
		}
		get_task_struct(them[made]);
		wake_up_process(them[made]);
	}
	for (at = 0; at < made; at++)
		while (READ_ONCE(them[at]->__state) != state || !wait_task_inactive(them[at], state))
			cond_resched();
	if (!count)
		count = hosted_soon_over();
	WRITE_ONCE(over, true);
	wake_up_all(&sleeping);
	for (at = 0; at < made; at++) {
		kthread_stop(them[at]);
		put_task_struct(them[at]);
	}
	return count;
}

static int __init rests_test(void)
{
	long soon = counted(false), lasting = counted(true);

	pr_info("hosted_rests: %s: of %d that wait for what is soon over %ld count, and of as many others %ld\n",
		soon >= SLEEPERS && lasting >= 0 && lasting < SLEEPERS ? "PASSED" : "FAILED", SLEEPERS, soon, lasting);
	return 0;
}
late_initcall_sync(rests_test);

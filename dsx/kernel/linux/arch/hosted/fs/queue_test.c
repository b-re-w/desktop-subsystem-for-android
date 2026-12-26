// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_all_loop_devices_have_one_queue
 *
 * Two loop devices ask for their queues as the driver does and get the same one. It still does what
 * one of them queues once the other is gone. Another driver's queue is its own.
 */

#include <linux/completion.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/printk.h>
#include <linux/workqueue.h>

static struct completion queue_done __initdata;

static void __init queue_say(struct work_struct *work)
{
	complete(&queue_done);
}

static int __init queue_test(void)
{
	struct workqueue_struct *first = alloc_workqueue("loop%d", WQ_UNBOUND | WQ_FREEZABLE, 0, 1);
	struct workqueue_struct *second = alloc_workqueue("loop%d", WQ_UNBOUND | WQ_FREEZABLE, 0, 2);
	struct workqueue_struct *other = alloc_workqueue("looped%d", WQ_UNBOUND | WQ_FREEZABLE, 0, 1);
	bool same = first && first == second, apart = other && other != first, does = false;
	struct work_struct work;

	if (first)
		destroy_workqueue(first);
	if (second) {
		init_completion(&queue_done);
		INIT_WORK_ONSTACK(&work, queue_say);
		queue_work(second, &work);
		does = wait_for_completion_timeout(&queue_done, 10 * HZ);
		cancel_work_sync(&work);
		destroy_work_on_stack(&work);
		destroy_workqueue(second);
	}
	if (other)
		destroy_workqueue(other);
	pr_info("hosted_queue: %s: two loop devices have %s, which %s once one of them is gone, and another driver's queue is %s\n",
		same && does && apart ? "PASSED" : "FAILED", same ? "one queue" : "two queues",
		does ? "works" : "does not work", apart ? "its own" : "not its own");
	return 0;
}
late_initcall(queue_test);

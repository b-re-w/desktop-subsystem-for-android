// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The part of a sleeping thread's kernel stack that holds nothing goes back to the host.
 *
 * A stack is 16 KiB, and the kernel writes all of it as it makes the thread. A thread that sleeps
 * mostly stands in the last page of it: below its stack pointer nothing is in use, and nobody reads
 * there. Android has some 850 threads at rest, nearly all asleep, so that is about three quarters of
 * what their stacks hold. The pages stay the stack's own. The host has their memory until the thread
 * goes that deep again, and they are zeroes then.
 *
 * It is part of the pass of small.c, so it is done when an app ended or the screen went off. A thread
 * that did not run since the last pass has used nothing since, and the host is not asked again.
 */

#include <linux/kernel.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/sched/task_stack.h>
#include <linux/wait.h>

#include <asm/host.h>
#include <asm/report.h>
#include <asm/stack.h>
#include <asm/vmalloc.h>

/* The pages the host was given. Only the round of reports writes it, one at a time. */
static unsigned long given;

/*
 * The task neither starts nor stops running meanwhile (task_call_func()). One that is on a processor
 * uses its stack. One that is not left its stack pointer in thread.sp before on_cpu said so, so that
 * is read first: a stack pointer from before the switch may be above what is in use.
 */
static int give_unused(struct task_struct *task, void *unused)
{
	unsigned long switches = task->nvcsw + task->nivcsw;
	unsigned long low = (unsigned long)task_stack_page(task);
	unsigned long sp, end;

	if (smp_load_acquire(&task->on_cpu) || task->thread.stack_given == switches)
		return 0;
	sp = task->thread.sp;
	if (sp < low || sp >= low + THREAD_SIZE)
		return 0;
	/* The kernel looks for a mark in the last word of a stack only with this option. */
	if (IS_ENABLED(CONFIG_SCHED_STACK_END_CHECK))
		low += PAGE_SIZE;
	/* A host with larger pages has a stack in one of them, so all of it is in use. */
	low = HOSTED_GRANULE_ALIGN(low);
	end = sp & HOSTED_GRANULE_MASK;
	if (low < end && !hosted_host->memory_free(__pa(low), end - low))
		return 0;
	task->thread.stack_given = switches;
	return low < end ? (end - low) >> PAGE_SHIFT : 0;
}

void hosted_stacks_give_back(void)
{
	struct task_struct *process, *task;

	rcu_read_lock();
	for_each_process_thread(process, task) {
		/* The stack of one that ended may be gone already. */
		if (!try_get_task_stack(task))
			continue;
		WRITE_ONCE(given, given + task_call_func(task, give_unused, NULL));
		put_task_stack(task);
	}
	rcu_read_unlock();
}

unsigned long hosted_stacks_given(void)
{
	return READ_ONCE(given);
}

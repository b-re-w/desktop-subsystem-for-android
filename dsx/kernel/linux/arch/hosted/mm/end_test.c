// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr4_nobody_waits_for_the_host_to_end_a_process
 *
 * The last user of an address space lets go of it and goes on, and does not end the host's process
 * itself: that is what the next task would wait for in the switch from a process that ended. The
 * host is asked to end it all the same, once, and has the pages of its queue until it says that the
 * process is gone, which may be long after it was asked: the process reads and writes them until then.
 *
 * Whoever the host refuses memory meanwhile may ask for the end itself, and hears that memory is on
 * its way until the host was asked. Else another program would end for it.
 *
 * nfr2_a_program_that_ended_leaves_no_process_to_an_idle_processor
 *
 * The processor that ran a program last holds its address space until it runs another, which it may
 * never do. The host is asked to end the process all the same: once the last user is gone and no task
 * has a thread there, not before, and not when that hold goes.
 */

#include <linux/completion.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>

#include <asm/host.h>
#include <asm/mmu_context.h>
#include <asm/refused.h>

/* The host's calls, with the end of a space watched. It stays: another processor may read it. */
static struct hosted_host watching;
static const struct hosted_host *real;
static DECLARE_COMPLETION(ended);
static unsigned long watched, queue;
static struct task_struct *by;
static bool queue_there;
/* The process of the space that is watched is gone, and the kernel has not heard of it yet. */
static bool gone;
static atomic_t times = ATOMIC_INIT(0);

static unsigned long watch_queues(unsigned long *queues, unsigned long capacity)
{
	if (!xchg(&gone, false))
		return real->queues_free(queues, capacity);
	queues[0] = __pa(queue);
	return 1;
}

/* No process ever had the space that is watched. It is one whose process takes its time to end. */
static unsigned long watch_close(unsigned long space, unsigned long shared)
{
	bool ours = space == READ_ONCE(watched);
	unsigned long free;

	if (ours) {
		by = current;
		queue_there = page_count(virt_to_page((void *)queue)) > 0;
		/* The test's own hold: nobody else gets the page once the kernel let go of it. */
		if (queue_there && !atomic_read(&times))
			get_page(virt_to_page((void *)queue));
		atomic_inc(&times);
	}
	free = real->space_close(space, shared);
	if (!ours)
		return free;
	complete(&ended);
	return 0;
}

/* The kernel has the queue until it hears that the process is gone, and lets go of it then. */
static const char *__init end_queue(void)
{
	struct page *page = virt_to_page((void *)queue);
	unsigned long until = jiffies + 60 * HZ;
	const char *wrong = NULL;

	/* Whoever asked the host is done with what it does after. */
	while (hosted_spaces_ending() && time_before(jiffies, until))
		schedule_timeout_uninterruptible(1);
	if (hosted_spaces_ending())
		wrong = "whoever asked the host to end it never came back";
	else if (page_count(page) != 2)
		wrong = "the pages of its queue were free while its process was still there";
	WRITE_ONCE(gone, true);
	hosted_queue_interrupt();
	if (!wrong && page_count(page) != 1)
		wrong = "the pages of its queue were not free once its process was gone";
	put_page(page);
	return wrong;
}

/* The host is asked to end it, once and by another task. With `asks`, the caller is refused memory. */
static const char *__init end_held(bool asks)
{
	if (asks) {
		hosted_spaces_end();
		/* In this order: one that is not to be asked for any more was asked for. */
		if (!hosted_spaces_ending() && !completion_done(&ended))
			return "its memory was not on its way, and the host not asked to end it";
	}
	if (!wait_for_completion_timeout(&ended, 60 * HZ))
		return "the host was never asked to end it while a processor held it";
	if (by == current && !asks)
		return "who let go of it ended it itself";
	if (!queue_there)
		return "the pages of its queue were free before the host let go of them";
	return NULL;
}

/* With `thread`, a task has a thread there for longer than anybody uses the address space. */
static const char *__init end_one(bool asks, bool thread)
{
	const char *wrong = NULL;
	struct mm_struct *mm = mm_alloc();

	if (!mm || !mm->context.space) {
		if (mm)
			mmput(mm);
		return "no address space";
	}
	queue = mm->context.queue;
	reinit_completion(&ended);
	atomic_set(&times, 0);
	WRITE_ONCE(watched, mm->context.space);
	if (thread)
		hosted_space_need(mm);
	/* As a processor does that has nothing to run after the program. */
	mmgrab_lazy_tlb(mm);
	mmput(mm);
	if (thread) {
		if (!mm->context.space)
			wrong = "it ended while a task had a thread there";
		hosted_space_let_go(mm);
	}
	if (!wrong)
		wrong = end_held(asks);
	mmdrop_lazy_tlb(mm);
	if (wrong)
		return wrong;
	wrong = end_queue();
	if (!wrong && atomic_read(&times) != 1)
		wrong = "the host was asked to end it more than once";
	return wrong;
}

static int __init end_test(void)
{
	const char *wrong;

	real = hosted_host;
	watching = *real;
	watching.space_close = watch_close;
	watching.queues_free = watch_queues;
	WRITE_ONCE(hosted_host, &watching);
	wrong = end_one(false, false);
	if (!wrong)
		wrong = end_one(true, false);
	if (!wrong)
		wrong = end_one(false, true);
	WRITE_ONCE(hosted_host, real);
	pr_info("hosted_end: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "a process ended on the host as its last user went, and held nobody up");
	return 0;
}
late_initcall_sync(end_test);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr4_nobody_waits_for_the_host_to_end_a_process
 *
 * The last user of an address space lets go of it and goes on, and does not end the host's process
 * itself: that is what the next task would wait for in the switch from a process that ended. The
 * host is asked to end it all the same, once, and has the pages of its queue until then.
 *
 * Whoever the host refuses memory meanwhile may ask for the end itself, and hears that memory is on
 * its way until the host was asked. Else another program would end for it.
 */

#include <linux/completion.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>

#include <asm/host.h>
#include <asm/refused.h>

/* The host's calls, with the end of a space watched. It stays: another processor may read it. */
static struct hosted_host watching;
static const struct hosted_host *real;
static DECLARE_COMPLETION(ended);
static unsigned long watched, queue;
static struct task_struct *by;
static bool queue_there;
static atomic_t times = ATOMIC_INIT(0);

static void watch_close(unsigned long space, unsigned long shared)
{
	bool ours = space == READ_ONCE(watched);

	if (ours) {
		by = current;
		queue_there = page_count(virt_to_page((void *)queue)) > 0;
		atomic_inc(&times);
	}
	real->space_close(space, shared);
	if (ours)
		complete(&ended);
}

/* With `asks`, the caller is refused memory as well. */
static const char *__init end_one(bool asks)
{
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
	mmput(mm);
	if (asks) {
		hosted_spaces_end();
		/* In this order: one that is not to be asked for any more was asked for. */
		if (!hosted_spaces_ending() && !completion_done(&ended))
			return "its memory was not on its way, and the host not asked to end it";
	}
	if (!wait_for_completion_timeout(&ended, 60 * HZ))
		return "the host was never asked to end it";
	if (by == current && !asks)
		return "who let go of it ended it itself";
	if (!queue_there)
		return "the pages of its queue were free before the host let go of them";
	if (atomic_read(&times) != 1)
		return "the host was asked to end it more than once";
	return NULL;
}

static int __init end_test(void)
{
	const char *wrong;

	real = hosted_host;
	watching = *real;
	watching.space_close = watch_close;
	WRITE_ONCE(hosted_host, &watching);
	wrong = end_one(false);
	if (!wrong)
		wrong = end_one(true);
	WRITE_ONCE(hosted_host, real);
	pr_info("hosted_end: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "a process's end on the host held nobody up");
	return 0;
}
late_initcall_sync(end_test);

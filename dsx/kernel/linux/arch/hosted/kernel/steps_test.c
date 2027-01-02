// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where the time of a child goes, from its maker's call until its maker hears of its end. For a kernel made to be
 * measured (CONFIG_HOSTED_TEST_SPENT).
 *
 * Each step ends where the next one begins, so together they are all of the child's time, whoever works or is waited
 * for in it. A program that is run in place of the child's own has three steps of its own at the end:
 *
 *   hosted_steps: 500 children, 3500 us each: copied 120, host 900, begins 60, code 200, file 90, ...
 *
 * Then how many of them found a host process there, and what became of the host processes of all programs that
 * ended meanwhile (mm/leave.c): a shell script's children are to have that of the one before.
 *
 *   hosted_steps: 498 found a host process within 1 ms and 2 waited; of 502 that ended 499 left theirs to the next child, ...
 *
 * It says so each time that as many more have ended, and begins anew. A test starts children of one kind meanwhile,
 * one after another (tests/spawns.c): of several at once the times are right and mean little.
 */

#include <linux/atomic.h>
#include <linux/kernel.h>
#include <linux/math64.h>
#include <linux/printk.h>
#include <linux/sched.h>

#include <asm/spent.h>
#include <asm/unistd.h>

#ifdef CONFIG_HOSTED_TEST_SPENT
/* After how many it says it. */
#define PART	500

static const char *const names[HOSTED_STEPS] = {
	[HOSTED_STEP_COPIED]		= "copied",
	[HOSTED_STEP_HOST]		= "host",
	[HOSTED_STEP_BEGINS]		= "begins",
	[HOSTED_STEP_CODE]		= "code",
	[HOSTED_STEP_FILE]		= "file",
	[HOSTED_STEP_ARGUMENTS]		= "arguments",
	[HOSTED_STEP_PASSED]		= "passed",
	[HOSTED_STEP_OLD]		= "old memory",
	[HOSTED_STEP_THREAD]		= "old thread",
	[HOSTED_STEP_MAPPED]		= "mapped",
	[HOSTED_STEP_NEW_HOST]		= "its host",
	[HOSTED_STEP_NEW_BEGINS]	= "its begin",
	[HOSTED_STEP_NEW_CODE]		= "its code",
	[HOSTED_STEP_MEMORY]		= "memory goes",
	[HOSTED_STEP_FILES]		= "files go",
	[HOSTED_STEP_CLOSED]		= "thread goes",
	[HOSTED_STEP_SPACE]		= "process goes",
	[HOSTED_STEP_HEARD]		= "heard",
};

static atomic64_t sums[HOSTED_STEPS];
static atomic64_t touches, touched_outside, outside_took;
/* How many had a host process at once, as one that was made ahead or another child's, and how many did not. */
static atomic64_t at_once, waited;
static atomic64_t lefts[HOSTED_KEPTS];
static atomic_t ended;
/* When the last one was done with, until its maker makes the next. */
static atomic64_t over;

void hosted_kept_count(enum hosted_kept what)
{
	atomic64_inc(&lefts[what]);
}

static void add(enum hosted_step step, u64 from, u64 until)
{
	/* The clocks of two processors differ a little. */
	if (until > from)
		atomic64_add(until - from, &sums[step]);
}

void hosted_step(enum hosted_step step)
{
	struct thread_struct *thread = &current->thread;
	u64 now;

	/* Of every task, also where the maker's call was not seen. */
	hosted_moment(HOSTED_MOMENT_STEP, step, 0, 0, 0);
	if (step == HOSTED_STEP_MAPPED)
		thread->ran_once = false;
	/* The kernel's own thread of the child begins once, and not again for a new program. */
	if (!thread->step_at || (step == HOSTED_STEP_COPIED && thread->step_program))
		return;
	/* The program that took the place of the child's own. */
	if (thread->step_program && step >= HOSTED_STEP_HOST && step <= HOSTED_STEP_CODE)
		step += HOSTED_STEP_NEW_HOST - HOSTED_STEP_HOST;
	now = hosted_spent_now();
	add(step, thread->step_at, now);
	/* To make a host process with its compartment takes more than ten times as long. */
	if (step == HOSTED_STEP_HOST || step == HOSTED_STEP_NEW_HOST)
		atomic64_inc(now - thread->step_at < NSEC_PER_MSEC ? &at_once : &waited);
	thread->step_at = now;
	if (step == HOSTED_STEP_MAPPED)
		thread->step_program = true;
	if (step == HOSTED_STEP_HOST || step == HOSTED_STEP_NEW_HOST)
		thread->step_begins = true;
}

void hosted_step_runs(void)
{
	hosted_woken_back();
	/* It is asked for each return of the kernel's process to a program, which one of these is for a thread. */
	if (!current->thread.ran_once) {
		current->thread.ran_once = true;
		hosted_moment(HOSTED_MOMENT_STEP, HOSTED_STEP_BEGINS, 0, 0, 0);
	}
	if (!current->thread.step_begins)
		return;
	current->thread.step_begins = false;
	hosted_step(HOSTED_STEP_BEGINS);
}

void hosted_step_call(long number)
{
	u64 now, before;

	switch (number) {
	case __NR_clone:
	case __NR_clone3:
#ifdef __NR_fork
	case __NR_fork:
#endif
#ifdef __NR_vfork
	case __NR_vfork:
#endif
		/* A child that makes children itself is no short one: what follows is theirs. */
		current->thread.step_at = 0;
		now = hosted_spent_now();
		before = atomic64_xchg(&over, 0);
		if (before)
			add(HOSTED_STEP_HEARD, before, now);
		current->thread.step_from = now;
		break;
	case __NR_execve:
	case __NR_execveat:
		hosted_step(HOSTED_STEP_CODE);
		break;
	}
}

void hosted_step_made(struct task_struct *task, bool is_thread)
{
	task->thread.step_at = is_thread ? 0 : current->thread.step_from;
	task->thread.step_program = false;
	task->thread.step_begins = false;
	task->thread.ran_once = false;
}

void hosted_step_touched(void)
{
	if (current->thread.step_at)
		atomic64_inc(&touches);
}

void hosted_step_touched_outside(u64 took)
{
	if (!current->thread.step_at)
		return;
	atomic64_inc(&touched_outside);
	atomic64_add(took, &outside_took);
}

static u64 each(atomic64_t *sum, unsigned int count)
{
	return div_u64(atomic64_xchg(sum, 0), count);
}

void hosted_step_over(void)
{
	struct thread_struct *thread = &current->thread;
	u64 left[HOSTED_KEPTS];
	char line[480];
	int length = 0;
	u64 all = 0;
	unsigned int at;

	if (!thread->step_at)
		return;
	hosted_step(HOSTED_STEP_SPACE);
	atomic64_set(&over, thread->step_at);
	thread->step_at = 0;
	if (atomic_inc_return(&ended) != PART)
		return;
	atomic_set(&ended, 0);
	for (at = 0; at < HOSTED_STEPS; at++) {
		u64 took = each(&sums[at], PART * NSEC_PER_USEC);

		all += took;
		if (took)
			length += scnprintf(line + length, sizeof(line) - length, "%s%s %llu", length ? ", " : "",
					    names[at], took);
	}
	pr_info("hosted_steps: %u children, %llu us each: %s; of a hundred of them %llu touches of memory, %llu of which left the compartment for %llu us\n",
		PART, all, line, each(&touches, PART / 100), each(&touched_outside, PART / 100),
		each(&outside_took, PART / 100 * NSEC_PER_USEC));
	for (at = 0, all = 0; at < HOSTED_KEPTS; at++) {
		left[at] = atomic64_xchg(&lefts[at], 0);
		all += left[at];
	}
	pr_info("hosted_steps: %lld found a host process within 1 ms and %lld waited; of %llu that ended %llu left theirs to the next child, and not: %llu ended by a signal, %llu with a maker that starts none after another, %llu as another user or elsewhere, %llu still held, %llu refused by the host\n",
		atomic64_xchg(&at_once, 0), atomic64_xchg(&waited, 0), all, left[HOSTED_KEPT_NEXT],
		left[HOSTED_KEPT_SIGNAL], left[HOSTED_KEPT_ALONE], left[HOSTED_KEPT_OTHER],
		left[HOSTED_KEPT_HELD], left[HOSTED_KEPT_REFUSED]);
	/* The next one's time does not have these lines in it. */
	atomic64_set(&over, 0);
}
#endif

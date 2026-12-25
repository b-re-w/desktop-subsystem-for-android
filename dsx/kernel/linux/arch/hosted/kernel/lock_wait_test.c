// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * xfr33_a_lock_keeps_all_but_one_out_and_nobody_waits_for_ever
 *
 * Four tasks for each processor want one lock, and hold it long enough at times that the others sleep.
 * Meanwhile a task on each of some processors takes and lets go of it without a pause, until all the
 * others had it as often as they are to: had one of those to wait for ever, the test would not end.
 * It says how often a waiter was passed by at most.
 *
 * Then what a lock costs that nobody else wants, beside the generic one, in the same loop.
 */

#include <linux/completion.h>
#include <linux/delay.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/ktime.h>
#include <linux/spinlock.h>

#define __no_arch_spinlock_redefine
#include <asm-generic/ticket_spinlock.h>

#define TASKS	4
#define ROUNDS	2000
#define PAIRS	1000000

static DEFINE_SPINLOCK(one);
static DEFINE_RWLOCK(many);
static unsigned long turns, first, second;
static int inside;
static atomic_t wrongs = ATOMIC_INIT(0), left = ATOMIC_INIT(0), most = ATOMIC_INIT(0);
static DECLARE_COMPLETION(done);

static void take_turn(bool waits)
{
	unsigned long before = READ_ONCE(turns), passed;
	int seen;

	spin_lock(&one);
	if (inside++)
		atomic_inc(&wrongs);
	passed = turns++ - before;
	if (waits) {
		seen = atomic_read(&most);
		while (passed > seen && !atomic_try_cmpxchg(&most, &seen, passed))
			;
		if (!(turns % 64))
			udelay(200);
	}
	/* A lock the processor has is not taken again, whatever a redone one is given. */
	if (spin_trylock(&one))
		atomic_inc(&wrongs);
	inside--;
	spin_unlock(&one);
}

static int waits(void *unused)
{
	int i;

	for (i = 0; i < ROUNDS; i++) {
		take_turn(true);
		if (i % 16 == 0) {
			write_lock(&many);
			first++;
			if (i % 256 == 0)
				udelay(100);
			second++;
			write_unlock(&many);
		} else {
			read_lock(&many);
			if (READ_ONCE(first) != READ_ONCE(second))
				atomic_inc(&wrongs);
			read_unlock(&many);
		}
		cond_resched();
	}
	if (atomic_dec_and_test(&left))
		complete(&done);
	return 0;
}

static int hogs(void *unused)
{
	while (!kthread_should_stop()) {
		take_turn(false);
		cond_resched();
	}
	return 0;
}

static void __init cost(void)
{
	arch_spinlock_t own = __ARCH_SPIN_LOCK_UNLOCKED, generic = __ARCH_SPIN_LOCK_UNLOCKED;
	u64 began, ours, theirs;
	int i;

	preempt_disable();
	began = ktime_get_ns();
	for (i = 0; i < PAIRS; i++) {
		arch_spin_lock(&own);
		arch_spin_unlock(&own);
	}
	ours = ktime_get_ns() - began;
	began = ktime_get_ns();
	for (i = 0; i < PAIRS; i++) {
		ticket_spin_lock(&generic);
		ticket_spin_unlock(&generic);
	}
	theirs = ktime_get_ns() - began;
	preempt_enable();
	pr_info("hosted_locks: a lock nobody else wants takes %llu ps, the generic one %llu ps\n",
		ours / (PAIRS / 1000), theirs / (PAIRS / 1000));
}

static int __init lock_wait_test(void)
{
	struct task_struct *hog[4] = {};
	unsigned int cpu, count = 0;
	const char *wrong = NULL;
	unsigned long wanted = ROUNDS * TASKS * num_online_cpus();

	atomic_set(&left, TASKS * num_online_cpus());
	/* On half of the processors at most: the others are to get there. */
	for_each_online_cpu(cpu) {
		if (count >= min_t(unsigned int, ARRAY_SIZE(hog), num_online_cpus() / 2))
			break;
		hog[count] = kthread_create_on_cpu(hogs, NULL, cpu, "hosted_hog/%u");
		if (!IS_ERR(hog[count]))
			wake_up_process(hog[count++]);
	}
	for_each_online_cpu(cpu) {
		int i;

		for (i = 0; i < TASKS; i++) {
			struct task_struct *task;

			task = kthread_create_on_cpu(waits, NULL, cpu, "hosted_waits/%u");
			if (IS_ERR(task))
				panic("hosted_locks: no task for the test\n");
			wake_up_process(task);
		}
	}
	wait_for_completion(&done);
	while (count)
		kthread_stop(hog[--count]);
	if (atomic_read(&wrongs))
		wrong = "two had a lock at once, or one took what it had";
	else if (turns < wanted)
		wrong = "a turn was lost";
	else if (atomic_read(&one.rlock.raw_lock.val) || atomic_read(&many.raw_lock.cnts))
		wrong = "a lock that nobody has or waits for is not free";
	cost();
	pr_info("hosted_locks: %s: %s; %lu turns, and a waiter was passed by %d times at most\n",
		wrong ? "FAILED" : "PASSED", wrong ?: "each had its turns", turns,
		atomic_read(&most));
	return 0;
}
late_initcall_sync(lock_wait_test);

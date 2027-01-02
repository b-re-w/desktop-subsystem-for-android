// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Whether the guest rests, or only waits a moment.
 *
 * The host keeps the process of a child that ended for the next child of a program that starts one after another
 * (mm/leave.c), and lets go of it as soon as the guest rests. All processors have nothing to do for a moment
 * also in the middle of such work, when whoever has the next part of it waits for a disk or for RCU's readers. Such a
 * wait is uninterruptible, as what it waits for is soon over whatever becomes of the program, and the load average
 * counts it as work for that reason. So does this, by the same count of the scheduler's. A task that waits for a
 * message, a key or a time is none of those.
 *
 * Nobody has to look again: what ends the wait has a processor run, and that one looks as it has nothing to do any
 * more.
 */

#include <linux/cpumask.h>

#include <asm/mmu_context.h>

#include "../../../kernel/sched/sched.h"

bool hosted_expects __read_mostly;

long hosted_soon_over(void)
{
	unsigned long sum = 0;
	int cpu;

	/* A task is counted where it went to sleep, and taken off where it is woken: only the sum says something. */
	for_each_possible_cpu(cpu)
		sum += READ_ONCE(cpu_rq(cpu)->nr_uninterruptible);
	return (long)sum;
}

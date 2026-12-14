// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * More than one processor. Each processor of the kernel is a thread of the host process.
 *
 * The host starts the first processor only, so the kernel knows of no other: the processors
 * it may have are the first alone (start_kernel() marks it), it brings none up, and it never
 * sends another processor an interrupt. What the second processor needs stops the kernel and
 * names itself if it is ever reached.
 */

#include <linux/cpumask.h>
#include <linux/init.h>
#include <linux/sched.h>
#include <linux/smp.h>

#include <asm/host.h>

void __init smp_prepare_cpus(unsigned int max_cpus)
{
}

void __init smp_cpus_done(unsigned int max_cpus)
{
}

int __cpu_up(unsigned int cpu, struct task_struct *idle)
{
	hosted_not_yet("a second processor");
}

void arch_smp_send_reschedule(int cpu)
{
	hosted_not_yet("an interrupt to another processor");
}

void arch_send_call_function_single_ipi(int cpu)
{
	hosted_not_yet("an interrupt to another processor");
}

void arch_send_call_function_ipi_mask(struct cpumask *mask)
{
	hosted_not_yet("an interrupt to another processor");
}

/* Stops the other processors, when the kernel halts or panics: there are none. */
void smp_send_stop(void)
{
}

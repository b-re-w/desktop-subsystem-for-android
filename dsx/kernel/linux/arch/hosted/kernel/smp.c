// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * More than one processor. Each processor of the kernel is a thread of the host process: the
 * host's thread that entered the kernel is the first, and the kernel starts the others, as
 * many as the host gives (hosted_host->processors). One processor interrupts another through
 * the host, which sets a bit in that processor's word of waiting interrupts and wakes it.
 */

#include <linux/completion.h>
#include <linux/cpu.h>
#include <linux/cpumask.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/task_stack.h>
#include <linux/smp.h>
#include <linux/time64.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/stack.h>

/*
 * The stack a processor that is starting takes first: the end of its idle task's, as
 * __cpu_up() left it. One processor starts at a time, and __cpu_up() waits for it.
 */
unsigned long hosted_starting_stack;

static DECLARE_COMPLETION(hosted_cpu_running);

/* Where the thread of a processor that starts enters the kernel (switch_<cpu>.S). */
void hosted_secondary_entry(const struct hosted_host *host);

void __init smp_prepare_cpus(unsigned int max_cpus)
{
}

void __init smp_cpus_done(unsigned int max_cpus)
{
}

int __cpu_up(unsigned int cpu, struct task_struct *idle)
{
	unsigned long *end = (unsigned long *)(task_stack_page(idle) + THREAD_SIZE);

	/* The words at the end of the stack that every kernel stack has (asm/stack.h). */
	task_thread_info(idle)->cpu = cpu;
	end[-HOSTED_STACK_TASK] = (unsigned long)idle;
	end[-HOSTED_STACK_IRQS_ON] = 0;
	end[-HOSTED_STACK_CPU] = cpu;
	hosted_starting_stack = (unsigned long)(end - HOSTED_STACK_WORDS);

	if (!hosted_host->processor_start(cpu, (unsigned long)hosted_secondary_entry)) {
		pr_crit("CPU%u: the host could not start a thread for it\n", cpu);
		return -EIO;
	}
	wait_for_completion_timeout(&hosted_cpu_running, msecs_to_jiffies(1000));
	if (!cpu_online(cpu)) {
		pr_crit("CPU%u: failed to come online\n", cpu);
		return -EIO;
	}
	return 0;
}

/*
 * The first C code of a processor after the first, on its idle task's stack, with interrupts
 * off. It ends in the idle loop, as the first processor does once the kernel has started.
 */
asmlinkage __visible void hosted_secondary_begin(void)
{
	unsigned int cpu = raw_smp_processor_id();
	struct mm_struct *mm = &init_mm;

	/* Kernel threads run in the kernel's own address space. */
	mmgrab(mm);
	current->active_mm = mm;

	notify_cpu_starting(cpu);
	hosted_timer_start(cpu);
	set_cpu_online(cpu, true);
	complete(&hosted_cpu_running);

	local_irq_enable();
	cpu_startup_entry(CPUHP_AP_ONLINE_IDLE);
}

static void hosted_send(unsigned int cpu, unsigned long interrupt)
{
	hosted_host->interrupt_send(cpu, interrupt);
}

void arch_smp_send_reschedule(int cpu)
{
	hosted_send(cpu, HOSTED_IRQ_RESCHEDULE);
}

void arch_send_call_function_single_ipi(int cpu)
{
	hosted_send(cpu, HOSTED_IRQ_CALL);
}

void arch_send_call_function_ipi_mask(struct cpumask *mask)
{
	unsigned int cpu;

	for_each_cpu(cpu, mask)
		hosted_send(cpu, HOSTED_IRQ_CALL);
}

void hosted_stop_this_cpu(void)
{
	set_cpu_online(raw_smp_processor_id(), false);
	hosted_host->processor_stop();
}

/*
 * Stops the other processors, when the kernel halts or panics. The kernel ends only when every
 * processor's thread has left it, so they are stopped before it ends. A processor stops when
 * it next takes interrupts, which is at once unless it has them off; one that keeps them off
 * is waited for a second, and the host's halt then waits for its thread.
 */
void smp_send_stop(void)
{
	unsigned int self = raw_smp_processor_id();
	unsigned long until;
	unsigned int cpu;

	if (num_online_cpus() <= 1)
		return;
	for_each_online_cpu(cpu)
		if (cpu != self)
			hosted_send(cpu, HOSTED_IRQ_STOP);

	until = hosted_host->clock() + NSEC_PER_SEC;
	while (num_online_cpus() > 1 && (long)(hosted_host->clock() - until) < 0)
		cpu_relax();
}

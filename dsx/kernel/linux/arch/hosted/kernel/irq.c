// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Interrupts: the host process delivers them to the kernel's processors.
 */

#include <linux/atomic.h>
#include <linux/hardirq.h>
#include <linux/init.h>
#include <linux/irq.h>
#include <linux/irq_work.h>
#include <linux/irqflags.h>
#include <linux/reboot.h>
#include <linux/sched.h>
#include <linux/smp.h>

#include <asm/host.h>
#include <asm/irq_regs.h>
#include <asm/irqflags.h>
#include <asm/ptrace.h>

/*
 * The host's words of waiting interrupts, from its table, one for each processor. Nothing waits
 * before the kernel starts, when only the first processor runs.
 */
static unsigned long hosted_irq_none;
unsigned long *hosted_irq_pending = &hosted_irq_none;

struct pt_regs hosted_kernel_regs;

/*
 * Called when the processor takes interrupts again and some wait. Each is handled as on any
 * machine: with interrupts off, between irq_enter() and irq_exit(). More may arrive meanwhile,
 * so it goes round until none waits.
 */
void hosted_irq_deliver_pending(void)
{
	unsigned long waiting;
	struct pt_regs *before, *regs = &hosted_kernel_regs;

	/* What a processor was doing is asked when its time is shared out. */
	if (current->thread.broken_off && !in_interrupt())
		regs = current_pt_regs();
	while ((waiting = xchg(hosted_irq_mine, 0)) != 0) {
		hosted_irqs_on = 0;
		irq_enter();
		before = set_irq_regs(regs);

		if (waiting & HOSTED_IRQ_STOP)
			hosted_stop_this_cpu();
		if (waiting & HOSTED_IRQ_TIMER)
			hosted_timer_interrupt();
		if (waiting & HOSTED_IRQ_RESCHEDULE)
			scheduler_ipi();
		if (waiting & HOSTED_IRQ_CALL)
			generic_smp_call_function_interrupt();
		if (waiting & HOSTED_IRQ_INPUT)
			hosted_console_input();
		if (waiting & HOSTED_IRQ_WORK)
			irq_work_run();
		if (waiting & HOSTED_IRQ_LINK)
			hosted_link_interrupt();
		/*
		 * As a machine's power button: the guest's own program for it ends the programs
		 * and writes what is not on the disks yet. Where there is none, the kernel
		 * writes what it can and powers off.
		 */
		if (waiting & HOSTED_IRQ_POWER)
			orderly_poweroff(true);

		set_irq_regs(before);
		irq_exit();
		hosted_irqs_on = 1;
	}
}

/*
 * The calling processor has work for when it takes interrupts: at once, if it takes them now,
 * and as soon as it does again if not. Without it the work would wait for the next tick, and
 * what it is for, such as the memory BPF's maps take their elements from, would run out.
 */
void arch_irq_work_raise(void)
{
	unsigned long flags;

	local_irq_save(flags);
	atomic_long_or(HOSTED_IRQ_WORK, (atomic_long_t *)hosted_irq_mine);
	local_irq_restore(flags);
}

/*
 * There is nothing to set up: no interrupt controller exists here, and no device with an
 * interrupt line. What interrupts the kernel is an event of the host process (a timer that
 * ran out, another processor's request), which arrives through hosted_irq_pending.
 */
void __init init_IRQ(void)
{
}

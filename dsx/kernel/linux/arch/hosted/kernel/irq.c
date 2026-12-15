// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Interrupts: the host process delivers them to the kernel's processors.
 */

#include <linux/atomic.h>
#include <linux/hardirq.h>
#include <linux/init.h>
#include <linux/irq.h>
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
	struct pt_regs *before;

	while ((waiting = xchg(hosted_irq_mine, 0)) != 0) {
		hosted_irqs_on = 0;
		irq_enter();
		before = set_irq_regs(&hosted_kernel_regs);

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

		set_irq_regs(before);
		irq_exit();
		hosted_irqs_on = 1;
	}
}

/*
 * There is nothing to set up: no interrupt controller exists here, and no device with an
 * interrupt line. What interrupts the kernel is an event of the host process (a timer that
 * ran out, another processor's request), which arrives through hosted_irq_pending.
 */
void __init init_IRQ(void)
{
}

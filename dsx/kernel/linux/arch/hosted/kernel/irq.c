// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Interrupts: the host process delivers them to the kernel's processors.
 */

#include <linux/init.h>
#include <linux/irq.h>

#include <asm/host.h>
#include <asm/irqflags.h>

/* Set by the host process when an interrupt arrived while the processor took none. */
unsigned long hosted_irq_pending;

void hosted_irq_deliver_pending(void)
{
	if (hosted_irq_pending)
		hosted_not_yet("hosted_irq_deliver_pending");
}

/*
 * There is nothing to set up: no interrupt controller exists here, and no device with an
 * interrupt line. What interrupts the kernel is an event of the host process (a timer that
 * ran out, another processor's request), which arrives through hosted_irq_pending.
 */
void __init init_IRQ(void)
{
}

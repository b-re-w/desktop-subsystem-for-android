/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef __ASM_HOSTED_IRQ_WORK_H
#define __ASM_HOSTED_IRQ_WORK_H

#include <linux/types.h>

/* A processor interrupts itself for work that must not wait for its next tick (irq.c). */
static inline bool arch_irq_work_has_interrupt(void)
{
	return true;
}

void arch_irq_work_raise(void);

#endif /* __ASM_HOSTED_IRQ_WORK_H */

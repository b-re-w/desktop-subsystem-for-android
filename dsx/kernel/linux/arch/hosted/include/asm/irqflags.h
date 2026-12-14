/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_IRQFLAGS_H
#define _ASM_HOSTED_IRQFLAGS_H

/*
 * The kernel's processors are host threads, and an interrupt is something the host process
 * delivers to one of them. Whether a processor takes interrupts is therefore a word of the
 * kernel's own, not a processor flag: the word in the thread_info of the task it runs, which
 * is found from the stack pointer and so needs nothing of the processor's own. An interrupt
 * that arrives while the word says no is kept, and arch_local_irq_restore() delivers it when
 * the word says yes again.
 */

#include <asm/current.h>
#include <asm/thread_info.h>

/* The thread_info is the first member of struct task_struct. */
#define hosted_irqs_on (((struct thread_info *)hosted_current())->irqs_on)

/* The host's word of waiting interrupts (asm/host.h). */
extern unsigned long *hosted_irq_pending;

void hosted_irq_deliver_pending(void);

#define arch_local_save_flags arch_local_save_flags
static inline unsigned long arch_local_save_flags(void)
{
	return hosted_irqs_on;
}

#define arch_local_irq_restore arch_local_irq_restore
static inline void arch_local_irq_restore(unsigned long flags)
{
	hosted_irqs_on = flags;
	if (flags && *(volatile unsigned long *)hosted_irq_pending)
		hosted_irq_deliver_pending();
}

#include <asm-generic/irqflags.h>

#endif

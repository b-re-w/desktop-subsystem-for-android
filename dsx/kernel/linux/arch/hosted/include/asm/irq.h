/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_IRQ_H
#define _ASM_HOSTED_IRQ_H

#include <asm-generic/irq.h>

#ifdef CONFIG_SMP
#include <linux/cpumask_types.h>

/*
 * What a report of stalled processors asks for each of them (kernel/smp.c). A processor that takes no
 * interrupts can say nothing itself, and its task's stack is that of its last switch: the host says
 * what the processor's thread is with.
 */
void arch_trigger_cpumask_backtrace(const struct cpumask *mask, int exclude_cpu);
#define arch_trigger_cpumask_backtrace arch_trigger_cpumask_backtrace
#endif

#endif

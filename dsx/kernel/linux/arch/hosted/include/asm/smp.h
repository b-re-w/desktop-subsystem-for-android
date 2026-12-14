/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SMP_H
#define _ASM_HOSTED_SMP_H

#include <linux/thread_info.h>

struct cpumask;

/* The processor a task runs on is in its thread_info, which the scheduler keeps. */
#define raw_smp_processor_id() (current_thread_info()->cpu)

void arch_send_call_function_single_ipi(int cpu);
void arch_send_call_function_ipi_mask(struct cpumask *mask);

#endif

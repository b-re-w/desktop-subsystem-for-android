/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_THREAD_INFO_H
#define _ASM_HOSTED_THREAD_INFO_H

#include <asm/page.h>

#define THREAD_SIZE_ORDER	2
#define THREAD_SIZE		(PAGE_SIZE << THREAD_SIZE_ORDER)

#ifndef __ASSEMBLY__

struct thread_info {
	unsigned long flags;
	int preempt_count;
	/* The processor the task runs on, or ran on last. */
	unsigned int cpu;
	/*
	 * Whether the processor the task runs on takes interrupts (asm/irqflags.h). A
	 * processor switches tasks with interrupts off only, so the word of the task that runs
	 * is the processor's own, and a task that does not run has 0 here.
	 */
	unsigned long irqs_on;
};

#define INIT_THREAD_INFO(task)			\
{						\
	.flags = 0,				\
	.preempt_count = INIT_PREEMPT_COUNT,	\
	.cpu = 0,				\
	.irqs_on = 0,				\
}

#endif /* __ASSEMBLY__ */

#define TIF_SIGPENDING		0
#define TIF_NEED_RESCHED	1
#define TIF_NOTIFY_RESUME	2
#define TIF_NOTIFY_SIGNAL	3
#define TIF_SYSCALL_TRACE	4
#define TIF_SYSCALL_AUDIT	5
#define TIF_SECCOMP		6
#define TIF_RESTORE_SIGMASK	7
#define TIF_MEMDIE		8

#define _TIF_SIGPENDING		(1UL << TIF_SIGPENDING)
#define _TIF_NEED_RESCHED	(1UL << TIF_NEED_RESCHED)
#define _TIF_NOTIFY_RESUME	(1UL << TIF_NOTIFY_RESUME)
#define _TIF_NOTIFY_SIGNAL	(1UL << TIF_NOTIFY_SIGNAL)
#define _TIF_SYSCALL_TRACE	(1UL << TIF_SYSCALL_TRACE)
#define _TIF_SYSCALL_AUDIT	(1UL << TIF_SYSCALL_AUDIT)
#define _TIF_SECCOMP		(1UL << TIF_SECCOMP)

#endif

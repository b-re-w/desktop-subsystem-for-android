/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_THREAD_INFO_H
#define _ASM_HOSTED_THREAD_INFO_H

#include <asm/page.h>
#include <asm/stack.h>

#ifndef __ASSEMBLY__

struct thread_info {
	unsigned long flags;
	int preempt_count;
	/* The processor the task runs on, or ran on last. */
	unsigned int cpu;
	/*
	 * The file of the host (its inode) that the path of the system call the task is in ended
	 * at, when the host has just said what that file is and nobody has used it yet. NULL
	 * when a system call begins.
	 */
	const void *told;
};

#define INIT_THREAD_INFO(task)			\
{						\
	.flags = 0,				\
	.preempt_count = INIT_PREEMPT_COUNT,	\
	.cpu = 0,				\
}

/* A new program begins, before anything of it is mapped (mm/host.c). */
void hosted_setup_new_exec(void);
#define arch_setup_new_exec hosted_setup_new_exec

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
#define TIF_SINGLESTEP		9
#define TIF_UPROBE		10
/* The program passes tagged pointers to system calls (PR_TAGGED_ADDR_ENABLE), on ARM64. */
#define TIF_TAGGED_ADDR		11

#define _TIF_SIGPENDING		(1UL << TIF_SIGPENDING)
#define _TIF_NEED_RESCHED	(1UL << TIF_NEED_RESCHED)
#define _TIF_NOTIFY_RESUME	(1UL << TIF_NOTIFY_RESUME)
#define _TIF_NOTIFY_SIGNAL	(1UL << TIF_NOTIFY_SIGNAL)
#define _TIF_SYSCALL_TRACE	(1UL << TIF_SYSCALL_TRACE)
#define _TIF_SYSCALL_AUDIT	(1UL << TIF_SYSCALL_AUDIT)
#define _TIF_SECCOMP		(1UL << TIF_SECCOMP)
#define _TIF_SINGLESTEP		(1UL << TIF_SINGLESTEP)
#define _TIF_UPROBE		(1UL << TIF_UPROBE)
#define _TIF_TAGGED_ADDR	(1UL << TIF_TAGGED_ADDR)

#endif

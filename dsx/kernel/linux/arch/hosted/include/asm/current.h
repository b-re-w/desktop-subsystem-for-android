/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CURRENT_H
#define _ASM_HOSTED_CURRENT_H

#ifndef __ASSEMBLY__

#include <asm/page.h>
#include <asm/thread_info.h>

struct task_struct;

/*
 * The task this processor runs is the one whose kernel stack the processor is on. Every
 * kernel stack is THREAD_SIZE bytes at a multiple of THREAD_SIZE in the kernel's memory, and
 * its last word names its task (copy_thread and hosted_start write it). So the task is
 * found from the stack pointer alone, by any processor, with no word of the processor's own:
 * a processor is a host thread, whose thread pointer is the host's to use.
 */
register unsigned long hosted_stack_pointer asm("rsp");

static __always_inline struct task_struct *hosted_current(void)
{
	unsigned long top = ((hosted_stack_pointer - hosted_memory_base) | (THREAD_SIZE - 1)) +
			    hosted_memory_base;

	return *(struct task_struct **)(top - (sizeof(unsigned long) - 1));
}

#define current hosted_current()

#endif /* __ASSEMBLY__ */

#endif

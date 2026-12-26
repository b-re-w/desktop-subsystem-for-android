/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_STACK_H
#define _ASM_HOSTED_STACK_H

/*
 * A task's kernel stack, and the two words at its end that belong to the processor running
 * the task. It includes nothing that could include it back: asm/irqflags.h needs it, and
 * nearly every header reaches that one.
 */

#include <vdso/page.h>

#define THREAD_SIZE_ORDER	2
#define THREAD_SIZE		(PAGE_SIZE << THREAD_SIZE_ORDER)

/*
 * The words below a stack's end: the task it is for, whether interrupts are taken, the processor
 * the task runs on, how often it waited awake (asm/vdso/processor.h), and where the code last noted
 * what whoever finishes its work needs (dsx/kernel/kept). A new stack's first frame is below them,
 * at a multiple of 16.
 */
#define HOSTED_STACK_TASK	1
#define HOSTED_STACK_IRQS_ON	2
#define HOSTED_STACK_CPU	3
#define HOSTED_STACK_RELAXES	4
#define HOSTED_STACK_NOTE	5
#define HOSTED_STACK_WORDS	6

#ifndef __ASSEMBLY__

struct task_struct;

/* Where the kernel's physical memory begins in the host process (asm/page.h). */
extern unsigned long hosted_memory_base;

#if defined(CONFIG_HOSTED_WASM) && !defined(BUILD_VDSO)
/* The compiler's own stack in memory: WebAssembly has none it can name (switch_wasm.c). */
#define hosted_stack_pointer ((unsigned long)__builtin_frame_address(0))
#elif defined(CONFIG_HOSTED_ARM64)
register unsigned long hosted_stack_pointer asm("sp");
#else
register unsigned long hosted_stack_pointer asm("rsp");
#endif

/*
 * Every kernel stack is THREAD_SIZE bytes at a multiple of THREAD_SIZE in the kernel's
 * memory, so the end of the stack the processor is on follows from the stack pointer alone.
 * A processor is a host thread, whose thread pointer is the host's to use, so what belongs to
 * the processor is found here rather than in a word of its own.
 */
static __always_inline unsigned long *hosted_stack_end(void)
{
	return (unsigned long *)((((hosted_stack_pointer - hosted_memory_base) |
				   (THREAD_SIZE - 1)) + hosted_memory_base) + 1);
}

/* The task this processor runs: the last word of its stack names it. */
static __always_inline struct task_struct *hosted_current(void)
{
	return (struct task_struct *)hosted_stack_end()[-HOSTED_STACK_TASK];
}

/*
 * Whether this processor takes interrupts. A processor switches tasks with interrupts off
 * only, so the word on the stack of the task that runs is the processor's own, and a task
 * that does not run has 0 here.
 */
#define hosted_irqs_on (hosted_stack_end()[-HOSTED_STACK_IRQS_ON])

/*
 * The number of this processor. __switch_to writes it on the stack of the task the processor
 * goes on with, the scheduler having put the task on this processor; thread_info.cpu says the
 * same, but the headers that need it here cannot reach struct thread_info.
 */
#define hosted_this_cpu (hosted_stack_end()[-HOSTED_STACK_CPU])

#endif /* __ASSEMBLY__ */

#endif

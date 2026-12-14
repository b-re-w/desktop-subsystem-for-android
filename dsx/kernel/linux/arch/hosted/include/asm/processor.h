/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PROCESSOR_H
#define _ASM_HOSTED_PROCESSOR_H

#include <asm/page.h>
#include <asm/ptrace.h>

/*
 * A guest process has the address space of an x86-64 Linux process with four levels of page
 * table: 47 bits, less the last page. It lives in its compartment, apart from the kernel's
 * addresses, so nothing of the kernel's has to fit above it.
 */
#define TASK_SIZE		_AC(0x00007ffffffff000, UL)
#define TASK_SIZE_MAX		TASK_SIZE
#define STACK_TOP		TASK_SIZE
#define STACK_TOP_MAX		TASK_SIZE
#define TASK_UNMAPPED_BASE	PAGE_ALIGN(TASK_SIZE / 3)

#ifndef __ASSEMBLY__

struct task_struct;

struct thread_struct {
	/* Where the task's kernel stack stood when the task was switched away from. */
	unsigned long sp;
	/* The guest process's registers. A kernel thread has none. */
	struct pt_regs regs;
	/* The guest process's FS and GS bases. */
	unsigned long fsbase;
	unsigned long gsbase;
};

#define INIT_THREAD	{ }

#define task_pt_regs(task)	(&(task)->thread.regs)
#define KSTK_EIP(task)		(task_pt_regs(task)->ip)
#define KSTK_ESP(task)		(task_pt_regs(task)->sp)

void start_thread(struct pt_regs *regs, unsigned long ip, unsigned long sp);
unsigned long __get_wchan(struct task_struct *task);

static inline void cpu_relax(void)
{
	__builtin_ia32_pause();
}

#endif /* __ASSEMBLY__ */

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SYSCALL_ARM64_H
#define _ASM_HOSTED_SYSCALL_ARM64_H

#include <linux/err.h>
#include <linux/sched.h>
#include <uapi/linux/audit.h>
#include <asm/ptrace.h>

/*
 * A guest process's system call as its registers hold it, by ARM64's convention: the number in
 * x8 (kept in syscallno), the arguments in x0 to x5, the result in x0. The first argument is kept
 * in orig_x0 as well, since the result takes its register.
 */
static inline int syscall_get_nr(struct task_struct *task, struct pt_regs *regs)
{
	return regs->syscallno;
}

static inline void syscall_set_nr(struct task_struct *task, struct pt_regs *regs, int nr)
{
	regs->syscallno = nr;
	/* A call that is not made says so in its result, as ARM64's Linux does. */
	if (nr == -1)
		regs->regs[0] = -ENOSYS;
}

static inline void syscall_rollback(struct task_struct *task, struct pt_regs *regs)
{
	regs->regs[0] = regs->orig_x0;
}

static inline long syscall_get_error(struct task_struct *task, struct pt_regs *regs)
{
	unsigned long error = regs->regs[0];

	return IS_ERR_VALUE(error) ? error : 0;
}

static inline long syscall_get_return_value(struct task_struct *task, struct pt_regs *regs)
{
	return regs->regs[0];
}

static inline void syscall_set_return_value(struct task_struct *task, struct pt_regs *regs,
					    int error, long value)
{
	regs->regs[0] = (long)error ?: value;
}

static inline void syscall_get_arguments(struct task_struct *task, struct pt_regs *regs,
					 unsigned long *arguments)
{
	arguments[0] = regs->orig_x0;
	arguments[1] = regs->regs[1];
	arguments[2] = regs->regs[2];
	arguments[3] = regs->regs[3];
	arguments[4] = regs->regs[4];
	arguments[5] = regs->regs[5];
}

static inline void syscall_set_arguments(struct task_struct *task, struct pt_regs *regs,
					 const unsigned long *arguments)
{
	regs->orig_x0 = arguments[0];
	regs->regs[0] = arguments[0];
	regs->regs[1] = arguments[1];
	regs->regs[2] = arguments[2];
	regs->regs[3] = arguments[3];
	regs->regs[4] = arguments[4];
	regs->regs[5] = arguments[5];
}

static inline int syscall_get_arch(struct task_struct *task)
{
	return AUDIT_ARCH_AARCH64;
}

#endif

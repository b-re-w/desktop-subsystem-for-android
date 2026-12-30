/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_GUARDS_H
#define _ASM_HOSTED_GUARDS_H

struct task_struct;

/*
 * The current task's thread is about to run its program: has the host give it what the task asked for, where
 * its address space has not got it yet (kernel/guards.c). The task has a thread, and is outside.
 */
void hosted_guards_run(void);

/* The task goes on with another program, for which it may have asked for less. */
void hosted_guards_exec(struct task_struct *task);

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SWITCH_TO_H
#define _ASM_HOSTED_SWITCH_TO_H

#include <asm-generic/switch_to.h>

/*
 * What a task that is not running has on top of its kernel stack: the registers a System V
 * function keeps for its caller, and where to go on. hosted_switch_stack() (switch.S) pushes
 * and pops exactly this, lowest address first.
 */
struct hosted_switch_frame {
	unsigned long r15;
	unsigned long r14;
	unsigned long r13;
	unsigned long r12;
	unsigned long bx;
	unsigned long bp;
	unsigned long ip;
};

/*
 * Leave the running task's stack, keeping where it stood in *keep, and go on with the stack
 * at take. It returns in the task that owns that stack, with the task that was left.
 */
struct task_struct *hosted_switch_stack(unsigned long *keep, unsigned long take,
					struct task_struct *left);

/* Where a new kernel thread begins: its function in r12, the function's argument in r13. */
void hosted_thread_start(void);

/* Where a task made by a guest process's fork or clone begins. */
void hosted_fork_start(void);

#endif

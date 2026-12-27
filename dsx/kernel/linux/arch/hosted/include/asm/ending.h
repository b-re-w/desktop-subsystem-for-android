/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ENDING_H
#define _ASM_HOSTED_ENDING_H

#include <linux/types.h>

struct mm_struct;
struct task_struct;

/* `task`, which runs a program or is about to, has `mm` from now on (kernel/ending.c). */
void hosted_lives(struct task_struct *task, struct mm_struct *mm);
/* `task` runs no code in `mm` any more. Said as often as one likes. */
void hosted_lives_no_more(struct task_struct *task, struct mm_struct *mm);

/*
 * Whether the current task's group is over, and waits for none of its threads to say where it was.
 * Called with the group's siglock held.
 */
bool hosted_group_is_over(void);

/*
 * The current task's group is over, and the task waits for its thread. The host stops the process when
 * nobody else lives in it, and the task is woken then. Whether that is so already: otherwise it is once
 * the last one leaves.
 */
bool hosted_group_ends(void);

#endif

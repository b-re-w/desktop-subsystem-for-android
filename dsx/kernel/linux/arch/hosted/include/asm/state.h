/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_STATE_H
#define _ASM_HOSTED_STATE_H

struct mm_struct;
struct task_struct;

/* Tells the host what the guest thinks of the process of an address space (mm/state.c). */
#ifdef CONFIG_HOSTED_PROCESS_STATES
void hosted_state_tell(struct task_struct *task, struct mm_struct *mm);
void hosted_state_awaited(struct mm_struct *mm);
void hosted_state_answered(struct mm_struct *mm);
#else
static inline void hosted_state_tell(struct task_struct *task, struct mm_struct *mm)
{
}
#endif

#endif

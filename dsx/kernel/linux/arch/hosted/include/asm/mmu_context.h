/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_MMU_CONTEXT_H
#define _ASM_HOSTED_MMU_CONTEXT_H

#include <linux/mm_types.h>

struct task_struct;

/*
 * An address space of guest processes begins and ends with what the host keeps for it, and
 * a processor that turns to another address space has nothing of its own to reload: the
 * guest process's compartment already holds that address space's memory.
 */

#define init_new_context init_new_context
int init_new_context(struct task_struct *task, struct mm_struct *mm);

#define destroy_context destroy_context
void destroy_context(struct mm_struct *mm);

static inline void switch_mm(struct mm_struct *prev, struct mm_struct *next,
			     struct task_struct *task)
{
}

/* A program takes the place of the one that ran in `prev`. */
#define activate_mm hosted_activate_mm
void hosted_activate_mm(struct mm_struct *prev, struct mm_struct *next);

#include <asm-generic/mm_hooks.h>
#include <asm-generic/mmu_context.h>

#endif

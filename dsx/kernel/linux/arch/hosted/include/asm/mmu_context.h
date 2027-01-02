/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_MMU_CONTEXT_H
#define _ASM_HOSTED_MMU_CONTEXT_H

#include <linux/mm_types.h>

#include <asm/report.h>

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

/*
 * A task has a host thread in the space of `mm`, and has it no more. The host's process ends once
 * nobody uses `mm` and the last such thread is gone: whoever only holds `mm` itself, as a processor
 * with nothing to run does, keeps none.
 */
void hosted_space_need(struct mm_struct *mm);
void hosted_space_let_go(struct mm_struct *mm);
/* Whether the host's process of `mm` can be no other program's than this one's. */
bool hosted_space_stays(const struct mm_struct *mm);
/* The processor leaves `from`, for whose program the host has a process ready (mm/space.c). */
void hosted_space_waits(struct task_struct *from);
/* The host may have a process ready for a program's next child, which goes as the guest rests. */
extern bool hosted_expects;
/* How many tasks wait for what ends by itself: kernel/rests.c. */
long hosted_soon_over(void);

static inline void switch_mm(struct mm_struct *prev, struct mm_struct *next,
			     struct task_struct *task)
{
}

/* A program takes the place of the one that ran in `prev`. */
#define activate_mm hosted_activate_mm
void hosted_activate_mm(struct mm_struct *prev, struct mm_struct *next);

/* The host's pages of `mm`, made by fork from `oldmm`, are where `oldmm` has them (mm/host.c). */
void hosted_host_pages_dup(struct mm_struct *oldmm, struct mm_struct *mm);

/* Has the host map the devices' memory a child's maker had, before the child runs (kernel/device.c). */
void hosted_devices_inherit(void);

/* Has the host's process of `mm` write to none of the pages that fork made its child's too. */
void hosted_space_forked(struct mm_struct *mm);

/* The pages of `oldmm` are `mm`'s as well now, until either writes to them. */
static inline int arch_dup_mmap(struct mm_struct *oldmm, struct mm_struct *mm)
{
	oldmm->context.forked = true;
	hosted_space_forked(oldmm);
	mm->context.vdso = oldmm->context.vdso;
	hosted_host_pages_dup(oldmm, mm);
	return 0;
}

static inline void arch_exit_mmap(struct mm_struct *mm)
{
	hosted_small_ending(mm);
}

/* The task leaves `mm`, as it ends or runs another program: its own host pages go. */
#define deactivate_mm hosted_deactivate_mm
void hosted_deactivate_mm(struct task_struct *task, struct mm_struct *mm);

static inline bool arch_vma_access_permitted(struct vm_area_struct *vma, bool write,
					     bool execute, bool foreign)
{
	return true;
}

#include <asm-generic/mmu_context.h>

#endif

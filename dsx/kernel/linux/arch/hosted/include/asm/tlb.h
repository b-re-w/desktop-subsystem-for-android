/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_TLB_H
#define _ASM_HOSTED_TLB_H

/*
 * How the kernel gathers what it changes in a program's tables, to tell of it at once. Where its code
 * runs in the program's compartment, it looks at what the changes come to: most of an mprotect() ends
 * there, as the host has nothing to do for it, or only has to have pages written no more (mm/space.c).
 */

#include <asm/page.h>
#include <asm/tlbflush.h>

#ifdef HOSTED_CHANGES_INSIDE

/* The entry of a page went from `was` to `is`: whether the host is to hear of it. */
bool hosted_entry_changed(pte_t was, pte_t is);
/* An entry was taken out of its table. */
void hosted_entry_gone(void);
/*
 * The pages whose entries changed from `start` to `end` lost at most the right to be written, and the
 * program's process hears of that without the host. False when the host is to be told as of any change.
 */
bool hosted_space_not_written(struct mm_struct *mm, unsigned long start, unsigned long end);

#define pte_needs_flush(was, is)			hosted_entry_changed(was, is)
#define __tlb_remove_tlb_entry(tlb, ptep, address)	hosted_entry_gone()

struct mmu_gather;
#define tlb_flush tlb_flush
static inline void tlb_flush(struct mmu_gather *tlb);

#include <asm-generic/tlb.h>

/* As the generic one, but for the pages that are only not to be written. */
static inline void tlb_flush(struct mmu_gather *tlb)
{
	struct vm_area_struct vma = {
		.vm_mm = tlb->mm,
		.vm_flags = (tlb->vma_exec ? VM_EXEC : 0) | (tlb->vma_huge ? VM_HUGETLB : 0),
	};

	if (tlb->fullmm || tlb->need_flush_all) {
		flush_tlb_mm(tlb->mm);
		return;
	}
	if (!tlb->end)
		return;
	if (tlb->cleared_ptes && !tlb->cleared_pmds && !tlb->cleared_puds && !tlb->cleared_p4ds &&
	    !tlb->freed_tables && !tlb->unshared_tables &&
	    hosted_space_not_written(tlb->mm, tlb->start, tlb->end))
		return;
	flush_tlb_range(&vma, tlb->start, tlb->end);
}

#else

#include <asm-generic/tlb.h>

#endif

#endif

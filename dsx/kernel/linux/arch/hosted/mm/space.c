// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * An address space of guest processes, as the host holds it: made, ended, and kept in step
 * with the kernel's page tables.
 */

#include <linux/mm.h>
#include <linux/mm_types.h>
#include <linux/sched.h>

#include <asm/host.h>
#include <asm/mmu_context.h>
#include <asm/pgtable.h>
#include <asm/tlbflush.h>

int init_new_context(struct task_struct *task, struct mm_struct *mm)
{
	hosted_not_yet("init_new_context");
}

void destroy_context(struct mm_struct *mm)
{
	hosted_not_yet("destroy_context");
}

void update_mmu_cache_range(struct vm_fault *fault, struct vm_area_struct *vma,
			    unsigned long address, pte_t *ptep, unsigned int count)
{
	hosted_not_yet("update_mmu_cache_range");
}

void flush_tlb_all(void)
{
	hosted_not_yet("flush_tlb_all");
}

void flush_tlb_mm(struct mm_struct *mm)
{
	hosted_not_yet("flush_tlb_mm");
}

void flush_tlb_page(struct vm_area_struct *vma, unsigned long address)
{
	hosted_not_yet("flush_tlb_page");
}

void flush_tlb_range(struct vm_area_struct *vma, unsigned long start, unsigned long end)
{
	hosted_not_yet("flush_tlb_range");
}

void flush_tlb_kernel_range(unsigned long start, unsigned long end)
{
	hosted_not_yet("flush_tlb_kernel_range");
}

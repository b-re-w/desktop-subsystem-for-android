// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where a program's new mapping goes, as x86-64's Linux chooses it. The rest of the kernel does what
 * every processor has in common; x86-64 alone chooses the way the mappings grow by its own rule
 * (arch_pick_mmap_layout), and has these flags of mmap:
 *
 * - MAP_32BIT: between 1 and 2 GiB, or nowhere. Code there is reached with addresses of 31 bits, as
 *   what makes code while it runs asks for (Android's translator of ARM apps keeps the addresses of
 *   its code in 32 bits).
 * - MAP_ABOVE4G: not below 4 GiB.
 *
 * Nothing of the host is at a program's addresses but what this kernel set aside there (mm/host.c),
 * so a place that is free here is free on the host.
 */

#include <linux/elf-randomize.h>
#include <linux/err.h>
#include <linux/hugetlb.h>
#include <linux/mm.h>
#include <linux/minmax.h>
#include <linux/mman.h>
#include <linux/personality.h>
#include <linux/random.h>
#include <linux/resource.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sizes.h>

#include <asm/elf.h>
#include <asm/processor.h>

/* A program that is placed at random has the first of these mappings anywhere in 32 MiB. */
#define LOW_START	SZ_1G
#define LOW_END		SZ_2G
#define LOW_RANDOM	SZ_32M

static unsigned long low_area(struct file *file, unsigned long hint, unsigned long length)
{
	struct vm_unmapped_area_info info = {
		.length = length,
		.low_limit = LOW_START,
		.high_limit = LOW_END,
	};
	struct vm_area_struct *vma;

	if (length > LOW_END)
		return -ENOMEM;
	/* A place the program names is its own to choose, as long as it ends below 2 GiB. */
	if (hint) {
		hint = PAGE_ALIGN(hint);
		vma = find_vma(current->mm, hint);
		if (hint <= LOW_END - length && (!vma || hint + length <= vm_start_gap(vma)))
			return hint;
	}
	if (current->flags & PF_RANDOMIZE)
		info.low_limit = randomize_page(LOW_START, LOW_RANDOM);
	if (file && is_file_hugepages(file))
		info.align_mask = huge_page_mask_align(file);
	return vm_unmapped_area(&info);
}

unsigned long arch_get_unmapped_area(struct file *file, unsigned long hint, unsigned long length,
				     unsigned long offset, unsigned long flags,
				     vm_flags_t vm_flags)
{
	if (!(flags & MAP_FIXED) && (flags & MAP_32BIT))
		return low_area(file, hint, length);
	/* From mmap_base up, which is far above 4 GiB. */
	return generic_get_unmapped_area(file, hint, length, offset, flags, vm_flags);
}

unsigned long arch_get_unmapped_area_topdown(struct file *file, unsigned long hint,
					     unsigned long length, unsigned long offset,
					     unsigned long flags, vm_flags_t vm_flags)
{
	unsigned long at;

	if (!(flags & MAP_FIXED) && (flags & MAP_32BIT))
		return low_area(file, hint, length);
	at = generic_get_unmapped_area_topdown(file, hint, length, offset, flags, vm_flags);
	if ((flags & (MAP_FIXED | MAP_ABOVE4G)) != MAP_ABOVE4G || IS_ERR_VALUE(at) || at >= SZ_4G)
		return at;
	/* The program named the place, or nothing from 4 GiB to mmap_base is free. */
	if (hint && at == PAGE_ALIGN(hint))
		return at;
	return generic_get_unmapped_area(file, 0, length, offset, flags, vm_flags);
}

unsigned long arch_randomize_brk(struct mm_struct *mm)
{
	return randomize_page(mm->brk, SZ_1G);
}

unsigned long arch_mmap_rnd(void)
{
	if (!(current->flags & PF_RANDOMIZE))
		return 0;
	return (get_random_long() & ((1UL << mmap_rnd_bits) - 1)) << PAGE_SHIFT;
}

/*
 * Whether a program's mappings go down from below its stack or up from a third of the addresses. On
 * x86-64 they go up only for a program or a system that asks for it. On other processors they do
 * as well for a program whose stack has no limit, which is why the common code does not choose here.
 */
void arch_pick_mmap_layout(struct mm_struct *mm, const struct rlimit *stack)
{
	unsigned long random = arch_mmap_rnd();
	unsigned long gap = stack->rlim_cur;
	unsigned long room = stack_guard_gap;

	mm->mmap_legacy_base = TASK_UNMAPPED_BASE + random;
	if ((current->personality & ADDR_COMPAT_LAYOUT) || sysctl_legacy_va_layout) {
		mm->mmap_base = mm->mmap_legacy_base;
		mm_flags_clear(MMF_TOPDOWN, mm);
		return;
	}
	if (current->flags & PF_RANDOMIZE)
		room += STACK_RND_MASK << PAGE_SHIFT;
	/* As large as the stack may grow, wherever it begins. No limit is the largest number. */
	if (gap + room > gap)
		gap += room;
	gap = clamp(gap, (unsigned long)SZ_128M, STACK_TOP / 6 * 5);
	mm->mmap_base = PAGE_ALIGN(STACK_TOP - gap - random);
	mm_flags_set(MMF_TOPDOWN, mm);
}

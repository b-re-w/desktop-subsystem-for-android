// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where a program's new mapping goes, as x86-64's Linux chooses it. The rest of the kernel does what
 * every processor has in common; these are the flags of mmap that x86-64 alone has:
 *
 * - MAP_32BIT: between 1 and 2 GiB, or nowhere. Code there is reached with addresses of 31 bits, as
 *   what makes code while it runs asks for (Android's translator of ARM apps keeps the addresses of
 *   its code in 32 bits).
 * - MAP_ABOVE4G: not below 4 GiB.
 *
 * Nothing of the host is at a program's addresses but what this kernel set aside there (mm/host.c),
 * so a place that is free here is free on the host.
 */

#include <linux/err.h>
#include <linux/hugetlb.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/random.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sizes.h>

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

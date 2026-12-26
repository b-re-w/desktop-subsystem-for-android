// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The vDSO in a program's memory: [vvar], the kernel's pages of the time, to read only, and right
 * after it [vdso], the code that reads them. Both are the same pages in every process: one page
 * of the time, which the kernel's own timekeeping writes (lib/vdso/datastore.c), one more for
 * each time namespace, and the vDSO itself.
 *
 * A program may move them, as on any Linux. Where the host's own function for the time is used
 * (asm/vdso/gettimeofday.h), the vDSO finds it by its distance, so there they stay where they
 * are, as the pages of the host itself do.
 */

#include <linux/err.h>
#include <linux/mm.h>
#include <linux/mmap_lock.h>
#include <linux/vdso_datastore.h>
#include <vdso/datapage.h>

#include <asm/vdso.h>
#include <asm/vdso/vsyscall.h>

#include "offsets.h"

/* The vDSO, in whole pages (image.S). */
extern const char hosted_vdso_start[], hosted_vdso_end[];

static vm_fault_t vdso_fault(const struct vm_special_mapping *mapping,
			     struct vm_area_struct *vma, struct vm_fault *fault)
{
	const char *at = hosted_vdso_start + (fault->pgoff << PAGE_SHIFT);

	if (at >= hosted_vdso_end)
		return VM_FAULT_SIGBUS;
	fault->page = virt_to_page(at);
	get_page(fault->page);
	return 0;
}

static int vdso_moved(const struct vm_special_mapping *mapping, struct vm_area_struct *vma)
{
	vma->vm_mm->context.vdso = vma->vm_start;
	return 0;
}

static const struct vm_special_mapping vdso_mapping = {
	.name = "[vdso]",
	.fault = vdso_fault,
	.mremap = vdso_moved,
};

unsigned long hosted_vdso_len(void)
{
	return VDSO_NR_PAGES * PAGE_SIZE + (hosted_vdso_end - hosted_vdso_start);
}

int hosted_vdso_map(struct mm_struct *mm, unsigned long at)
{
	unsigned long data = VDSO_NR_PAGES * PAGE_SIZE;
	vm_flags_t stays = at ? VM_SEALED : 0;
	struct vm_area_struct *vma;
	int error = 0;

	BUILD_BUG_ON(VDSO_NR_PAGES != __VDSO_PAGES);
	if (mmap_write_lock_killable(mm))
		return -EINTR;
	if (!at) {
		at = get_unmapped_area(NULL, 0, hosted_vdso_len(), 0, 0);
		if (IS_ERR_VALUE(at)) {
			error = (int)at;
			goto out;
		}
	} else if (find_vma_intersection(mm, at, at + hosted_vdso_len())) {
		error = -EEXIST;
		goto out;
	}
	vma = vdso_install_vvar_mapping(mm, at);
	if (!IS_ERR(vma)) {
		vm_flags_set(vma, stays);
		/* A debugger may write a breakpoint there: the program then has a copy of its own. */
		vma = _install_special_mapping(mm, at + data, hosted_vdso_end - hosted_vdso_start,
					       VM_READ | VM_EXEC | VM_MAYREAD | VM_MAYWRITE |
					       VM_MAYEXEC | VM_SEALED_SYSMAP | stays,
					       &vdso_mapping);
	}
	if (IS_ERR(vma))
		error = PTR_ERR(vma);
	else
		mm->context.vdso = at + data;
out:
	mmap_write_unlock(mm);
	return error;
}

#ifdef CONFIG_HOSTED_ARM64
unsigned long hosted_vdso_sigreturn(struct mm_struct *mm)
{
	return mm->context.vdso ? mm->context.vdso + HOSTED_VDSO_sigreturn : 0;
}
#endif

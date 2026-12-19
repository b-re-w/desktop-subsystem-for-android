// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's own pages in a guest process. Where the host's kernel carries out some of a guest
 * process's calls itself (kernel/pass.c), the code that hands the process's other calls to this
 * kernel runs in the guest process, at addresses of the process. This kernel owns the process's
 * memory map, so it is the one that sets those addresses aside, as it would those of a vDSO:
 * one run of pages for the process (hosted_host->host_pages of them), and one for each of its
 * threads (host_thread_pages). It never gives the process a page of its own there, and the runs
 * show as [host] in /proc/<pid>/maps. Nothing else of the host is at the process's addresses.
 *
 * The process's run is sealed: the program cannot unmap, move or change it, as it cannot a
 * sealed vDSO. A thread's run goes when the thread does, and only this kernel takes it away.
 * Where the host has no such pages, as on a host with compartments, nothing is set aside.
 */

#include <linux/binfmts.h>
#include <linux/err.h>
#include <linux/mm.h>
#include <linux/mm_types.h>
#include <linux/mmap_lock.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>

#include <asm/host.h>
#include <asm/host_pages.h>
#include <asm/mmu_context.h>

/* The pages are the host's: this kernel has none to give there, and reads nothing of them. */
static vm_fault_t host_fault(const struct vm_special_mapping *mapping,
			     struct vm_area_struct *vma, struct vm_fault *fault)
{
	return VM_FAULT_SIGBUS;
}

/* The host's code is where the host put it, and a thread's stack is where the thread uses it. */
static int host_mremap(const struct vm_special_mapping *mapping, struct vm_area_struct *moved)
{
	return -EINVAL;
}

static const struct vm_special_mapping process_pages = {
	.name = "[host]",
	.fault = host_fault,
	.mremap = host_mremap,
};

static const struct vm_special_mapping thread_pages = {
	.name = "[host]",
	.fault = host_fault,
	.mremap = host_mremap,
};

/*
 * Sets aside `length` bytes of `mm` as `mapping`, at `hint` if they are free there. The address,
 * or an error number negated.
 */
static unsigned long set_aside(struct mm_struct *mm, unsigned long hint, unsigned long length,
			       vm_flags_t flags, const struct vm_special_mapping *mapping)
{
	struct vm_area_struct *vma;
	unsigned long address;

	if (mmap_write_lock_killable(mm))
		return -EINTR;
	address = get_unmapped_area(NULL, hint, length, 0, 0);
	if (!IS_ERR_VALUE(address)) {
		vma = _install_special_mapping(mm, address, length, flags, mapping);
		if (IS_ERR(vma))
			address = PTR_ERR(vma);
	}
	mmap_write_unlock(mm);
	return address;
}

/*
 * Every program has the host's pages of its process. A program that a host process goes on
 * with has them where the old one had them, when they are free in its map, so the host's code
 * stays where it runs.
 */
int arch_setup_additional_pages(struct linux_binprm *bprm, int uses_interp)
{
	struct mm_struct *mm = current->mm;
	unsigned long length = hosted_host->host_pages << PAGE_SHIFT;
	unsigned long address;

	if (!length)
		return 0;
	address = set_aside(mm, mm->context.host_at, length,
			    VM_READ | VM_EXEC | VM_MAYREAD | VM_MAYEXEC | VM_DONTDUMP | VM_SEALED,
			    &process_pages);
	if (IS_ERR_VALUE(address)) {
		mm->context.host_at = 0;
		return address;
	}
	mm->context.host_at = address;
	hosted_host->space_host(mm->context.space, address);
	return 0;
}

/* The process made by fork has its maker's map, the host's pages of the process in it. */
void hosted_host_pages_dup(struct mm_struct *oldmm, struct mm_struct *mm)
{
	mm->context.host_at = oldmm->context.host_at;
	if (mm->context.host_at)
		hosted_host->space_host(mm->context.space, mm->context.host_at);
}

bool hosted_host_thread_pages(void)
{
	struct thread_struct *thread = &current->thread;
	unsigned long length = hosted_host->host_thread_pages << PAGE_SHIFT;
	unsigned long address;

	if (!length)
		return true;
	/* Not copied by fork: the new process's thread gets its own. */
	address = set_aside(current->mm, 0, length,
			    VM_READ | VM_WRITE | VM_MAYREAD | VM_MAYWRITE | VM_DONTCOPY |
				    VM_DONTDUMP,
			    &thread_pages);
	if (IS_ERR_VALUE(address))
		return false;
	thread->host_pages = address;
	hosted_host->guest_host_pages(thread->guest, address);
	return true;
}

void hosted_deactivate_mm(struct task_struct *task, struct mm_struct *mm)
{
	unsigned long address = task->thread.host_pages;
	struct vm_area_struct *vma;

	if (!address)
		return;
	task->thread.host_pages = 0;
	mmap_write_lock(mm);
	vma = vma_lookup(mm, address);
	if (vma && vma_is_special_mapping(vma, &thread_pages))
		do_munmap(mm, address, vma->vm_end - vma->vm_start, NULL);
	mmap_write_unlock(mm);
}

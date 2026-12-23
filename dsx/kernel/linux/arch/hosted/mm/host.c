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

#include <asm/elf.h>
#include <asm/host.h>
#include <asm/host_pages.h>
#include <asm/mmu_context.h>
#include <asm/vdso.h>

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
 * Sets aside `length` bytes of `mm` as `mapping`: exactly at `at` when it is not 0, where the
 * host's own pages already are and cannot move, or anywhere free otherwise. The address, or an
 * error number negated (-EEXIST when something of the program is at `at`). `room` bytes right
 * after it are free then too.
 */
static unsigned long set_aside(struct mm_struct *mm, unsigned long at, unsigned long length,
			       unsigned long room, vm_flags_t flags,
			       const struct vm_special_mapping *mapping)
{
	struct vm_area_struct *vma;
	unsigned long address;

	if (mmap_write_lock_killable(mm))
		return -EINTR;
	if (at)
		address = find_vma_intersection(mm, at, at + length + room) ? -EEXIST : at;
	else
		address = get_unmapped_area(NULL, 0, length + room, 0, 0);
	if (!IS_ERR_VALUE(address)) {
		vma = _install_special_mapping(mm, address, length, flags, mapping);
		if (IS_ERR(vma))
			address = PTR_ERR(vma);
	}
	mmap_write_unlock(mm);
	return address;
}

/* A thread's pages are not copied by fork: the new process's thread gets its own. */
#define THREAD_FLAGS (VM_READ | VM_WRITE | VM_MAYREAD | VM_MAYWRITE | VM_DONTCOPY | VM_DONTDUMP)

/*
 * Every program has the host's pages of its process. A program that a host process goes on with
 * has them where the old one had them, since the host's code runs there and does not move, and
 * the thread that runs it keeps its own pages where they were, since its handler's stack is
 * there. A program whose own segments are already there cannot run in that process.
 *
 * It has the vDSO beside them (vdso/vma.c).
 */
int arch_setup_additional_pages(struct linux_binprm *bprm, int uses_interp)
{
	struct mm_struct *mm = current->mm;
	struct thread_struct *thread = &current->thread;
	unsigned long length = hosted_host->host_pages << PAGE_SHIFT;
	/* The host process goes on with this program (hosted_activate_mm). */
	bool going_on = mm->context.host_at;
	unsigned long address;
	/* Where the host has its own function for the time there, the vDSO is right after it. */
	unsigned long room = hosted_host->host_clock ? hosted_vdso_len() : 0;
	int error;

	if (!length)
		return hosted_vdso_map(mm, 0);
	/* A new host process makes a new host thread, whose pages are set aside when it runs. */
	if (!going_on)
		thread->host_pages = 0;
	address = set_aside(mm, mm->context.host_at, length, room,
			    VM_READ | VM_EXEC | VM_MAYREAD | VM_MAYEXEC | VM_DONTDUMP | VM_SEALED,
			    &process_pages);
	if (IS_ERR_VALUE(address)) {
		mm->context.host_at = 0;
		return address;
	}
	mm->context.host_at = address;
	hosted_host->space_host(mm->context.space, address);
	error = hosted_vdso_map(mm, room ? address + length : 0);
	if (error)
		return error;
	if (thread->host_pages) {
		address = set_aside(mm, thread->host_pages,
				    hosted_host->host_thread_pages << PAGE_SHIFT, 0, THREAD_FLAGS,
				    &thread_pages);
		if (IS_ERR_VALUE(address)) {
			thread->host_pages = 0;
			return address;
		}
	}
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
	/* The thread went on into a new program, and its pages with it. */
	if (thread->host_pages) {
		hosted_host->guest_host_pages(thread->guest, thread->host_pages);
		return true;
	}
	address = set_aside(current->mm, 0, length, 0, THREAD_FLAGS, &thread_pages);
	if (IS_ERR_VALUE(address))
		return false;
	thread->host_pages = address;
	hosted_host->guest_host_pages(thread->guest, address);
	return true;
}

/*
 * The task leaves `mm`, as it ends or as it runs another program. Its pages go from `mm`, which
 * may live on as the address space of the process that made it by vfork. A task that runs another
 * program keeps their address: where its host process goes on with the new program, its host
 * thread's stack is still there, so the new program has the pages there too
 * (arch_setup_additional_pages), and nothing of the program is mapped over the stack the thread's
 * handler is on while the call runs.
 *
 * A task that ends leaves its address space before its host thread is told (exit_thread), and
 * that thread waits on its channel and runs its handler in these pages until then. Were they
 * free meanwhile, another thread of the process could be given them, and the host would map that
 * one's pages over the stack the ending thread is on. So they stay where they are, as the
 * address space's, until the host thread is gone (hosted_host_thread_pages_gone).
 */
static void take_thread_pages(struct mm_struct *mm, unsigned long address)
{
	struct vm_area_struct *vma;

	mmap_write_lock(mm);
	vma = vma_lookup(mm, address);
	if (vma && vma_is_special_mapping(vma, &thread_pages))
		do_munmap(mm, address, vma->vm_end - vma->vm_start, NULL);
	mmap_write_unlock(mm);
}

void hosted_deactivate_mm(struct task_struct *task, struct mm_struct *mm)
{
	unsigned long address = task->thread.host_pages;

	if (!address || !mm)
		return;
	if (task->flags & PF_EXITING) {
		mmgrab(mm);
		task->thread.host_mm = mm;
		return;
	}
	take_thread_pages(mm, address);
}

void hosted_host_thread_pages_gone(struct task_struct *task)
{
	struct mm_struct *mm = task->thread.host_mm;

	if (!mm)
		return;
	task->thread.host_mm = NULL;
	/* An address space that nobody uses any more has taken everything away already. */
	if (mmget_not_zero(mm)) {
		take_thread_pages(mm, task->thread.host_pages);
		mmput(mm);
	}
	mmdrop(mm);
	task->thread.host_pages = 0;
}

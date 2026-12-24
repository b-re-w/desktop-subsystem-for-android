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
 * sealed vDSO. Only this kernel takes a thread's run away, once the thread is off it
 * (take_free_runs).
 * Where the host has no such pages, as on a host with compartments, nothing is set aside.
 */

#include <linux/binfmts.h>
#include <linux/err.h>
#include <linux/mm.h>
#include <linux/mm_types.h>
#include <linux/mmap_lock.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/uaccess.h>

#include <asm/elf.h>
#include <asm/ending.h>
#include <asm/host.h>
#include <asm/host_pages.h>
#include <asm/mmu_context.h>
#include <asm/processor.h>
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

/*
 * A thread that ends, or that runs another program, leaves its run set aside in the address space it
 * leaves: the host thread waits on its channel and runs its handler in these pages until it was told
 * to end and did. Were they free meanwhile, another thread of the process could be given them, and the
 * host would map that one's pages over the stack the ending thread is on.
 *
 * Nobody waits for that: every thread of the program can write what the ending one runs on, so a
 * program could keep whoever waits for as long as it likes. The addresses are taken back when the host
 * says that nothing of its own is there any more, before the next run is set aside. A program that
 * keeps its host threads from ending keeps no more than these addresses of its own by that.
 */
static void take_free_runs(struct mm_struct *mm)
{
	unsigned long length = hosted_host->host_thread_pages << PAGE_SHIFT;
	unsigned long address;

	if (!atomic_read(&mm->context.leaving))
		return;
	while ((address = hosted_host->guest_pages_free(mm->context.space))) {
		mmap_write_lock(mm);
		do_munmap(mm, address, length, NULL);
		mmap_write_unlock(mm);
		atomic_dec(&mm->context.leaving);
	}
}

/* A thread's pages are not copied by fork: the new process's thread gets its own. */
#define THREAD_FLAGS (VM_READ | VM_WRITE | VM_MAYREAD | VM_MAYWRITE | VM_DONTCOPY | VM_DONTDUMP)

/*
 * Every program has the host's pages of its process. A program that a host process goes on with
 * has them where the old one had them, since the host's code runs there and does not move. The
 * thread that ran the old one is still on its own pages, its handler's stack among them, so those
 * stay set aside as well until it is off them, and the new program's thread gets others. A program
 * linked for the very addresses they are at cannot run in that process.
 *
 * Where the host has its own function for the time there, the vDSO is right after them
 * (vdso/vma.c), and stays there as they do, so it has its place with them.
 */
static int set_aside_for_program(struct mm_struct *mm)
{
	struct thread_struct *thread = &current->thread;
	unsigned long length = hosted_host->host_pages << PAGE_SHIFT;
	unsigned long address;
	/* Where the host has its own function for the time there, the vDSO is right after it. */
	unsigned long room = hosted_host->host_clock ? hosted_vdso_len() : 0;
	int error;

	address = set_aside(mm, mm->context.host_at, length, room,
			    VM_READ | VM_EXEC | VM_MAYREAD | VM_MAYEXEC | VM_DONTDUMP | VM_SEALED,
			    &process_pages);
	if (IS_ERR_VALUE(address)) {
		mm->context.host_at = 0;
		return address;
	}
	mm->context.host_at = address;
	hosted_host->space_host(mm->context.space, address);
	if (room) {
		error = hosted_vdso_map(mm, address + length);
		if (error)
			return error;
	}
	if (thread->host_pages) {
		address = set_aside(mm, thread->host_pages,
				    hosted_host->host_thread_pages << PAGE_SHIFT, 0, THREAD_FLAGS,
				    &thread_pages);
		thread->host_pages = 0;
		if (IS_ERR_VALUE(address))
			return address;
		atomic_inc(&mm->context.leaving);
	}
	return 0;
}

/*
 * A new program begins, and nothing of it is mapped yet but its arguments. When its host process
 * is the old program's (hosted_activate_mm), the host's pages have their place already, so they
 * take it now: the loader then finds places for the program and its interpreter around them, as
 * it does around anything that is mapped. Those are chosen at random, and once the program is
 * mapped over the host's pages it is too late: the old program is gone, and the kernel can only
 * end the process.
 */
void hosted_setup_new_exec(void)
{
	struct mm_struct *mm = current->mm;
	int error;

	if (!mm->context.host_at)
		return;
	error = set_aside_for_program(mm);
	/* Nobody hears of it here: arch_setup_additional_pages() tells the loader. */
	if (error)
		mm->context.host_at = error;
}

/*
 * Where a program that names an interpreter goes: from two thirds of the addresses on, as on any
 * Linux, unless the host's pages, which cannot move, may be in its way there. They are far above
 * that where a process has 47 or 48 bits of addresses, but an ARM64 host may give it only 39, of
 * which those pages take a good part. The program then goes in the middle of the largest range
 * that is free. The host's pages are at most half of the addresses (the host starts no kernel
 * otherwise), so that range is longer than the eighth of the addresses the place is chosen from
 * at random (setup_arch).
 */
unsigned long hosted_program_base(void)
{
	struct mm_struct *mm = current->mm;
	unsigned long base = PAGE_ALIGN(TASK_SIZE / 3 * 2);
	unsigned long random = TASK_SIZE / 8;
	unsigned long from = hosted_user_start;
	unsigned long longest = 0;
	unsigned long at = base;
	struct vm_area_struct *vma;
	VMA_ITERATOR(areas, mm, 0);

	mmap_read_lock(mm);
	/* The place chosen, and a third of that range again for the program and its heap. */
	if (!find_vma_intersection(mm, base, base + random + random / 3))
		goto out;
	for_each_vma(areas, vma) {
		if (vma->vm_start > from && vma->vm_start - from > longest) {
			longest = vma->vm_start - from;
			at = from;
		}
		from = vma->vm_end;
	}
	if (TASK_SIZE > from && TASK_SIZE - from > longest) {
		longest = TASK_SIZE - from;
		at = from;
	}
	base = longest > random ? PAGE_ALIGN(at + (longest - random) / 2) : at;
out:
	mmap_read_unlock(mm);
	return base;
}

/* The program is mapped. One that has a new host process gets the host's pages beside it. */
int arch_setup_additional_pages(struct linux_binprm *bprm, int uses_interp)
{
	struct mm_struct *mm = current->mm;
	unsigned long already = mm->context.host_at;
	int error = 0;

	if (IS_ERR_VALUE(already)) {
		mm->context.host_at = 0;
		return already;
	}
	if (!already && hosted_host->host_pages) {
		/* A new host process makes a new host thread, whose pages are set aside when it runs. */
		current->thread.host_pages = 0;
		error = set_aside_for_program(mm);
	}
	/* A vDSO that does not go with the host's pages goes anywhere free. */
	if (!error && !(hosted_host->host_pages && hosted_host->host_clock))
		error = hosted_vdso_map(mm, 0);
	return error;
}

/* The process made by fork has its maker's map, the host's pages of the process in it. */
void hosted_host_pages_dup(struct mm_struct *oldmm, struct mm_struct *mm)
{
	mm->context.host_at = oldmm->context.host_at;
	if (mm->context.host_at)
		hosted_host->space_host(mm->context.space, mm->context.host_at);
}

bool hosted_host_thread_pages(bool *begins)
{
	struct thread_struct *thread = &current->thread;
	unsigned long length = hosted_host->host_thread_pages << PAGE_SHIFT;
	unsigned long address;

	*begins = false;
	if (!length)
		return true;
	take_free_runs(current->mm);
	address = set_aside(current->mm, 0, length, 0, THREAD_FLAGS, &thread_pages);
	if (IS_ERR_VALUE(address))
		return false;
	thread->host_pages = address;
	*begins = hosted_host->guest_host_pages(thread->guest, address);
	return true;
}

/*
 * The task leaves `mm`, as it ends or as it runs another program. Its pages stay set aside there: `mm`
 * may live on, as the address space of the task's other threads, or of the process that made it by
 * vfork. A task that runs another program keeps their address: where its host process goes on with the
 * new program, they are set aside there too (hosted_setup_new_exec), and nothing of the program is
 * mapped over the stack the thread's handler is on while the call runs.
 */
void hosted_deactivate_mm(struct task_struct *task, struct mm_struct *mm)
{
	if (!mm)
		return;
	hosted_lives_no_more(task, mm);
	if (!task->thread.host_pages)
		return;
	/* Whether the host process can go on with another program depends on who still leaves. */
	if (!(task->flags & PF_EXITING))
		take_free_runs(mm);
	atomic_inc(&mm->context.leaving);
}

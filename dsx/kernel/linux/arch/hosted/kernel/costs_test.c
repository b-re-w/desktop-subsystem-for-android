// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the kernel's own part of a few calls takes, without the way in from a program: getppid, a
 * read of 4 KiB the kernel has in memory, a futex wake that finds nobody, the first touch of a page,
 * and mmap with munmap. Each is done in groups, and the median and the least of the groups are said,
 * so that one the host took the processor from does not count.
 *
 * It checks nothing but that each call does what it is timed for.
 */

#include <linux/completion.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/futex.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/ktime.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/mmu_context.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sort.h>
#include <linux/syscalls.h>

#define GROUPS	101
#define EACH	1000
#define TOUCHED	256

static DECLARE_COMPLETION(done);
static struct file *file;
static char *room;
static unsigned long area;
static u64 took[GROUPS];

static int parent(int rounds)
{
	while (rounds--)
		sys_getppid();
	return 0;
}

static int read_hit(int rounds)
{
	while (rounds--) {
		loff_t at = 0;

		if (kernel_read(file, room, PAGE_SIZE, &at) != PAGE_SIZE)
			return -EIO;
	}
	return 0;
}

static int wake_nobody(int rounds)
{
	while (rounds--) {
		if (do_futex((u32 __user *)area, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, 1, NULL, NULL, 0, 0))
			return -EIO;
	}
	return 0;
}

static unsigned long map(unsigned long pages)
{
	return vm_mmap(NULL, 0, pages * PAGE_SIZE, PROT_READ | PROT_WRITE,
		       MAP_PRIVATE | MAP_ANONYMOUS, 0);
}

static int map_and_unmap(int rounds)
{
	while (rounds--) {
		unsigned long at = map(1);

		if (IS_ERR_VALUE(at) || vm_munmap(at, PAGE_SIZE))
			return -ENOMEM;
	}
	return 0;
}

static int by_value(const void *one, const void *other)
{
	u64 a = *(const u64 *)one, b = *(const u64 *)other;

	return a < b ? -1 : a > b;
}

static void say(const char *what, int each)
{
	sort(took, GROUPS, sizeof(*took), by_value, NULL);
	pr_info("hosted_costs: %s: %llu ps, at least %llu ps\n", what,
		div_u64(took[GROUPS / 2] * 1000, each), div_u64(took[0] * 1000, each));
}

static int groups(const char *what, int (*work)(int rounds))
{
	int i;

	for (i = 0; i < GROUPS; i++) {
		u64 began = ktime_get_ns();
		int error = work(EACH);

		took[i] = ktime_get_ns() - began;
		if (error)
			return error;
		cond_resched();
	}
	say(what, EACH);
	return 0;
}

/* The fault alone: neither the way the processor takes to it nor the end of the pages is timed. */
static int touches(void)
{
	int i, page;

	for (i = 0; i < GROUPS; i++) {
		unsigned long at = map(TOUCHED);
		vm_fault_t fault = 0;
		u64 began;

		if (IS_ERR_VALUE(at))
			return -ENOMEM;
		began = ktime_get_ns();
		for (page = 0; page < TOUCHED && !(fault & VM_FAULT_ERROR); page++) {
			unsigned long address = at + page * PAGE_SIZE;
			struct vm_area_struct *vma;

			mmap_read_lock(current->mm);
			vma = vma_lookup(current->mm, address);
			fault = vma ? handle_mm_fault(vma, address, FAULT_FLAG_WRITE, NULL) :
				      VM_FAULT_SIGSEGV;
			mmap_read_unlock(current->mm);
		}
		took[i] = ktime_get_ns() - began;
		vm_munmap(at, TOUCHED * PAGE_SIZE);
		if (fault & VM_FAULT_ERROR)
			return -EFAULT;
		cond_resched();
	}
	say("the first touch of a page", TOUCHED);
	return 0;
}

static int in_a_program(void)
{
	struct mm_struct *mm = mm_alloc();
	loff_t at = 0;
	int error;

	if (!mm)
		return -ENOMEM;
	mm->task_size = TASK_SIZE;
	arch_pick_mmap_layout(mm, &current->signal->rlim[RLIMIT_STACK]);
	/* The thread gives it back as it ends. */
	kthread_use_mm(mm);
	area = map(1);
	if (IS_ERR_VALUE(area))
		return area;
	room = (char *)get_zeroed_page(GFP_KERNEL);
	if (!room)
		return -ENOMEM;
	file = filp_open("/hosted_costs", O_CREAT | O_RDWR, 0600);
	if (IS_ERR(file))
		return PTR_ERR(file);
	if (kernel_write(file, room, PAGE_SIZE, &at) != PAGE_SIZE)
		return -EIO;
	pr_info("hosted_costs: the file is of %s\n", file_inode(file)->i_sb->s_type->name);
	error = groups("getppid", parent) ?: groups("a read of 4 KiB in memory", read_hit) ?:
		groups("a futex wake of nobody", wake_nobody) ?: touches() ?:
		groups("mmap and munmap", map_and_unmap);
	fput(file);
	free_page((unsigned long)room);
	return error;
}

static int costs(void *unused)
{
	int error = in_a_program();

	pr_info("hosted_costs: %s %d\n", error ? "FAILED" : "PASSED", error);
	complete(&done);
	return 0;
}

static int __init costs_test(void)
{
	struct task_struct *task = kthread_run(costs, NULL, "hosted_costs");

	if (IS_ERR(task))
		panic("hosted_costs: no task for the test\n");
	wait_for_completion(&done);
	return 0;
}
late_initcall_sync(costs_test);

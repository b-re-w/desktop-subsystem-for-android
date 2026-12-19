// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The functions a task is in, from its kernel stack.
 *
 * The kernel is built with frame pointers, so each function that calls another has a record on
 * the stack: where its caller's record is, and above that the address it returns to. The
 * records are followed only while they go up inside the task's own stack, so a task that runs
 * on another processor meanwhile gives a wrong list at worst.
 */

#include <linux/align.h>
#include <linux/compiler.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/sched/debug.h>
#include <linux/sched/task_stack.h>
#include <linux/stacktrace.h>

#include <asm/current.h>
#include <asm/processor.h>
#include <asm/sections.h>
#include <asm/stack.h>
#include <asm/switch_to.h>

struct record {
	unsigned long caller;
	unsigned long returns_to;
};

/* Whether `size` bytes at `address` are in the part of the task's stack that holds frames. */
static bool on_stack(struct task_struct *task, unsigned long address, unsigned long size)
{
	unsigned long low = (unsigned long)task_stack_page(task);
	unsigned long high = low + THREAD_SIZE - HOSTED_STACK_WORDS * sizeof(unsigned long);

	return IS_ALIGNED(address, sizeof(unsigned long)) && address >= low &&
	       address <= high - size;
}

/*
 * No exception and no interrupt enters the kernel from its own code, so the registers are a guest
 * process's, which are no place on a kernel stack, or say which record to begin with.
 */
noinline void arch_stack_walk(stack_trace_consume_fn consume, void *cookie,
			      struct task_struct *task, struct pt_regs *regs)
{
	unsigned long at;

	if (regs && user_mode(regs))
		return;
	if (regs && frame_pointer(regs)) {
		task = current;
		at = frame_pointer(regs);
	} else if (!task || task == current) {
		task = current;
		at = (unsigned long)__builtin_frame_address(0);
	} else {
		unsigned long sp = READ_ONCE(task->thread.sp);
		const struct hosted_switch_frame *left = (void *)sp;

		if (!on_stack(task, sp, sizeof(*left)) ||
		    !consume(cookie, READ_ONCE(left->hosted_frame_lr)))
			return;
		at = READ_ONCE(left->hosted_frame_fp);
	}
	while (on_stack(task, at, sizeof(struct record))) {
		const struct record *record = (void *)at;
		unsigned long caller = READ_ONCE(record->caller);

		if (!consume(cookie, READ_ONCE(record->returns_to)) || caller <= at)
			return;
		at = caller;
	}
}

/*
 * The host process puts the kernel somewhere else each time, so an address is shown with its
 * place in the kernel's file too, which is what a symbol table is searched for.
 */
static bool show_entry(void *level, unsigned long address)
{
	printk("%s %pS (vmlinux+0x%lx)\n", (const char *)level, (void *)address,
	       address - (unsigned long)_text);
	return true;
}

void show_stack(struct task_struct *task, unsigned long *sp, const char *level)
{
	if (task && !try_get_task_stack(task))
		return;
	printk("%sCall Trace:\n", level);
	arch_stack_walk(show_entry, (void *)level, task, NULL);
	if (task)
		put_task_stack(task);
}

static bool first_outside_scheduler(void *found, unsigned long address)
{
	if (in_sched_functions(address))
		return true;
	*(unsigned long *)found = address;
	return false;
}

/* Where a task that sleeps is waiting. The caller keeps it asleep. */
unsigned long __get_wchan(struct task_struct *task)
{
	unsigned long found = 0;

	if (!try_get_task_stack(task))
		return 0;
	arch_stack_walk(first_outside_scheduler, &found, task, NULL);
	put_task_stack(task);
	return found;
}

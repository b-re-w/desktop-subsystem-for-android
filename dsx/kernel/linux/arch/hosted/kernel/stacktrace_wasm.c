// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The functions a task is in. WebAssembly keeps them where no code can read them, so the kernel has
 * none to show. The browser does: a trace the kernel prints of the running task is followed by the
 * browser's own, with the kernel's names (print_stack).
 */

#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/sched/debug.h>
#include <linux/stacktrace.h>

#include <asm/current.h>
#include <asm/host_wasm.h>
#include <asm/processor.h>

/* Shows, where the kernel's messages go, the functions the caller is in. */
extern void hosted_print_stack(void) HOSTED_IMPORT("print_stack");

noinline void arch_stack_walk(stack_trace_consume_fn consume, void *cookie,
			      struct task_struct *task, struct pt_regs *regs)
{
}

void show_stack(struct task_struct *task, unsigned long *sp, const char *level)
{
	if (task && task != current) {
		printk("%sCall Trace: not known of a task that does not run\n", level);
		return;
	}
	printk("%sCall Trace:\n", level);
	hosted_print_stack();
}

unsigned long __get_wchan(struct task_struct *task)
{
	return 0;
}

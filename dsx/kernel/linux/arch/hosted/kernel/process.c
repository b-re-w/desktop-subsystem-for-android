// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Tasks: starting one, switching between two, and what a task shows of itself.
 */

#include <linux/printk.h>
#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/sched/debug.h>
#include <linux/sched/task.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/switch_to.h>

int copy_thread(struct task_struct *task, const struct kernel_clone_args *args)
{
	hosted_not_yet("copy_thread");
}

struct task_struct *__switch_to(struct task_struct *from, struct task_struct *to)
{
	hosted_not_yet("__switch_to");
}

void flush_thread(void)
{
	hosted_not_yet("flush_thread");
}

/* Where a task that sleeps is waiting. 0 says the architecture cannot tell. */
unsigned long __get_wchan(struct task_struct *task)
{
	return 0;
}

void show_regs(struct pt_regs *regs)
{
	pr_info("ip %016lx sp %016lx flags %016lx\n", regs->ip, regs->sp, regs->flags);
	pr_info("ax %016lx bx %016lx cx %016lx dx %016lx\n",
		regs->ax, regs->bx, regs->cx, regs->dx);
	pr_info("si %016lx di %016lx bp %016lx r8 %016lx\n",
		regs->si, regs->di, regs->bp, regs->r8);
	pr_info("r9 %016lx r10 %016lx r11 %016lx r12 %016lx\n",
		regs->r9, regs->r10, regs->r11, regs->r12);
	pr_info("r13 %016lx r14 %016lx r15 %016lx\n", regs->r13, regs->r14, regs->r15);
}

void show_stack(struct task_struct *task, unsigned long *sp, const char *level)
{
	/* There is no unwinder: the kernel is built without frame records it could follow. */
	printk("%sstack at %px (no unwinder)\n", level, sp);
}

/*
 * Nothing to run: the processor's host thread waits in the host until an interrupt does.
 * Called with interrupts off and returns with them off; the interrupt is taken when the idle
 * loop turns them on.
 */
void arch_cpu_idle(void)
{
	hosted_host->idle();
}

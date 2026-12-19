// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Tasks: starting one, switching between two, and what a task shows of itself.
 */

#include <linux/errno.h>
#include <linux/gfp.h>
#include <linux/hw_breakpoint.h>
#include <linux/mm.h>
#include <linux/personality.h>
#include <linux/printk.h>
#include <linux/ptrace.h>
#include <linux/random.h>
#include <linux/sched.h>
#include <linux/sched/debug.h>
#include <linux/sched/task.h>
#include <linux/sched/task_stack.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/host_pages.h>
#include <asm/current.h>
#include <asm/exec.h>
#include <asm/pass.h>
#include <asm/processor.h>
#include <asm/switch_to.h>

/*
 * A new thread of a guest process starts with its maker's floating point and vector registers
 * and their control words, as with its other registers. The host's thread for it is made when
 * it first runs, and takes them then.
 */
static int copy_extended(struct thread_struct *thread)
{
	unsigned long area = __get_free_pages(GFP_KERNEL, HOSTED_EXTENDED_ORDER);
	unsigned long length, parts;

	if (!area)
		return -ENOMEM;
	length = hosted_host->guest_extended(current->thread.guest, __pa(area),
					     HOSTED_EXTENDED_MOST, &parts);
	if (!length) {
		free_pages(area, HOSTED_EXTENDED_ORDER);
		return -EAGAIN;
	}
	thread->extended = area;
	thread->extended_length = length;
	return 0;
}

/*
 * A new task starts as if it had been switched away from: a frame on top of its own kernel
 * stack that the first switch to it pops. A kernel thread's frame leads to
 * hosted_thread_start with its function and the argument.
 */
int copy_thread(struct task_struct *task, const struct kernel_clone_args *args)
{
	struct hosted_switch_frame *frame;
	struct thread_struct *thread = &task->thread;
	unsigned long *end = (unsigned long *)(task_stack_page(task) + THREAD_SIZE);
	unsigned long top;

	/*
	 * Below the words at the stack's end (asm/stack.h), which keep the stack 16 bytes
	 * aligned when the frame has been popped and hosted_thread_start makes its first call.
	 */
	top = (unsigned long)(end - HOSTED_STACK_WORDS);
	/*
	 * The stack's last word names its task: it is how the task is found. The word before
	 * it says whether the processor takes interrupts: the task is a copy of one that took
	 * them, and it starts, as every task a processor switches to, with them off. The
	 * processor's number is written when a processor switches to the task.
	 */
	memset(end - HOSTED_STACK_WORDS, 0, HOSTED_STACK_WORDS * sizeof(*end));
	end[-HOSTED_STACK_TASK] = (unsigned long)task;
	frame = (struct hosted_switch_frame *)top - 1;
	memset(frame, 0, sizeof(*frame));
	if (args->fn) {
		frame->r12 = (unsigned long)args->fn;
		frame->r13 = (unsigned long)args->fn_arg;
		frame->ip = (unsigned long)hosted_thread_start;
		memset(thread, 0, sizeof(*thread));
	} else {
		/*
		 * The task's copy of the calling thread's registers is whole: a system call
		 * that makes a task fetches them first. The new thread returns 0 from the call,
		 * on its own stack and with its own thread pointer when the caller gave them.
		 */
		frame->ip = (unsigned long)hosted_fork_start;
		thread->regs.ax = 0;
		if (args->stack)
			thread->regs.sp = args->stack;
		if (args->flags & CLONE_SETTLS)
			thread->fsbase = args->tls;
		thread->guest = 0;
		/* The parent's work to send pages home is its own (mm/own.c). */
		thread->home_armed = false;
		thread->whole = true;
		thread->changed = true;
		thread->in_syscall = false;
		/* A debugger's breakpoints are the traced thread's, and a new host thread has none. */
		memset(thread->ptrace_bps, 0, sizeof(thread->ptrace_bps));
		thread->ptrace_dr7 = 0;
		thread->debug_status = 0;
		memset(thread->debug_given, 0, sizeof(thread->debug_given));
		/*
		 * The calls its seccomp filters may refuse are the maker's, as the filters are, and
		 * the new host thread is told of them before it runs (kernel/pass.c).
		 */
		thread->broke = false;
		thread->restart_here = false;
		thread->pass_told = false;
		thread->pass_tid = 0;
		thread->pass_filter = NULL;
		/* The new host thread's own pages are set aside when it first runs (mm/host.c). */
		thread->host_pages = 0;
		thread->host_mm = NULL;
		hosted_pass_clone(task, args->flags);
	}
	thread->sp = (unsigned long)frame;
	return args->fn ? 0 : copy_extended(thread);
}

/*
 * Called with interrupts off. The task that goes on is the current one once the processor is
 * on its stack. It counts as the scheduler's, so that a sleeping task is shown to wait where
 * it called the scheduler.
 */
__sched struct task_struct *__switch_to(struct task_struct *from, struct task_struct *to)
{
	unsigned long *end = (unsigned long *)(task_stack_page(to) + THREAD_SIZE);

	/* The scheduler put the task on this processor, which says so on the task's stack. */
	end[-HOSTED_STACK_CPU] = task_thread_info(to)->cpu;
	return hosted_switch_stack(&from->thread.sp, to->thread.sp, from);
}

/*
 * The selectors and flags an x86-64 Linux program starts with: 64-bit code and data of the
 * least privilege, and interrupts on. A compartment gives the program exactly these, and a
 * program or a debugger that looks at its registers finds what it finds on real hardware.
 */
#define HOSTED_USER_CS		0x33
#define HOSTED_USER_SS		0x2b
#define HOSTED_USER_FLAGS	0x202

/* A program takes the place of the one the task ran: nothing of the old one's stays. */
void flush_thread(void)
{
	flush_ptrace_hw_breakpoint(current);
	exit_thread(current);
	current->thread.fsbase = 0;
	current->thread.gsbase = 0;
}

/* The host's thread goes with the program it ran: with the task, or with what it ran before. */
void exit_thread(struct task_struct *task)
{
	if (task->thread.guest)
		hosted_host->guest_close(task->thread.guest);
	task->thread.guest = 0;
	/* Its pages go once the host thread is gone from them. */
	hosted_host_thread_pages_gone(task);
	/* The next host thread starts with no breakpoint. */
	memset(task->thread.debug_given, 0, sizeof(task->thread.debug_given));
	/* A task that ends before it ran still has what it was to start with. */
	if (task->thread.extended)
		free_pages(task->thread.extended, HOSTED_EXTENDED_ORDER);
	task->thread.extended = 0;
}

/* No two programs have their stack at the same place in a page. It is aligned to 16 bytes. */
unsigned long arch_align_stack(unsigned long sp)
{
	if (randomize_va_space && !(current->personality & ADDR_NO_RANDOMIZE))
		sp -= get_random_u32_below(2 * PAGE_SIZE);
	return ALIGN_DOWN(sp, 16);
}

/* The registers a new program begins with: its entry, its stack, and nothing else. */
void start_thread(struct pt_regs *regs, unsigned long ip, unsigned long sp)
{
	memset(regs, 0, sizeof(*regs));
	regs->ip = ip;
	regs->sp = sp;
	regs->cs = HOSTED_USER_CS;
	regs->ss = HOSTED_USER_SS;
	regs->flags = HOSTED_USER_FLAGS;
	current->thread.whole = true;
	current->thread.changed = true;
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

/*
 * Nothing to run: the processor's host thread waits in the host until an interrupt does.
 * Called with interrupts off and returns with them off; the interrupt is taken when the idle
 * loop turns them on.
 */
void arch_cpu_idle(void)
{
	hosted_host->idle();
}

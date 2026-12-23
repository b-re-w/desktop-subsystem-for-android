/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PROCESSOR_H
#define _ASM_HOSTED_PROCESSOR_H

#include <linux/types.h>
#include <asm/page.h>
#include <asm/ptrace.h>
#include <asm/vdso/processor.h>

/* What a thread has of the host's processor beside its registers. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/processor_arm64.h>
#else
#include <asm/processor_x86_64.h>
#endif

/*
 * A guest process has the addresses the host's compartments give it, which the host says
 * when it starts the kernel. It lives in its compartment, apart from the kernel's addresses,
 * so nothing of the kernel's has to fit above it.
 */
#ifndef __ASSEMBLY__
extern unsigned long hosted_user_start;
extern unsigned long hosted_user_end;
#endif
#define TASK_SIZE		hosted_user_end
#define TASK_SIZE_MAX		TASK_SIZE
#define STACK_TOP		TASK_SIZE
#define STACK_TOP_MAX		TASK_SIZE
#define TASK_UNMAPPED_BASE	PAGE_ALIGN(TASK_SIZE / 3)

#ifndef __ASSEMBLY__

struct task_struct;
struct perf_event;

/* The words of a set of calls, a bit for each by its number up to 512. */
#define HOSTED_NARROWED_WORDS	8

struct thread_struct {
	/* Where the task's kernel stack stood when the task was switched away from. */
	unsigned long sp;
	/* The guest process's registers. A kernel thread has none. */
	struct pt_regs regs;
	/*
	 * The rest of what the host hands over with the registers, right after them: the host
	 * reads on (HOSTED_REGISTERS words in all).
	 */
	HOSTED_THREAD_AFTER_REGS
	/* The host's name for the thread that runs the guest process's code; 0 before it runs. */
	unsigned long guest;
	/*
	 * The registers above are all the thread's now. When it leaves for a system call the
	 * host hands over the call alone, and the rest is fetched by whoever needs it
	 * (hosted_regs_whole).
	 */
	bool whole;
	/* The kernel changed the registers: the thread runs on with exactly them. */
	bool changed;
	/* The page the task allocates is for the process alone, and stays out of the kernel's. */
	bool leaves_page;
	/*
	 * The task handles a fault of the process's own on an anonymous mapping: a large folio
	 * of movable pages it allocates meanwhile is that process's memory (mm/own.c).
	 */
	bool leaves_large;
	/* The thread left for a system call and has not run on since. */
	bool in_syscall;
	/* An interrupt broke the thread's own code off, and is being handled. */
	bool broken_off;
	/* The trap flag in the registers is a debugger's doing, not the program's. */
	bool stepped;
	/*
	 * Sends the pages a plain get_user_pages() of the task brought home when the task returns
	 * to its program (mm/own.c), armed when home_armed.
	 */
	struct callback_head home_work;
	bool home_armed;
	/* A page was held still then: the task looks again after its program ran. */
	bool home_left;
	/*
	 * The pages that hold the extended state a new thread starts with, its maker's, and its
	 * length there. 0 once the thread has it.
	 */
	unsigned long extended;
	unsigned long extended_length;
	/*
	 * The thread's last exception, and a debugger's breakpoints of it, as the processor has
	 * them.
	 */
	HOSTED_THREAD_CPU
	/*
	 * Where the host's kernel carries out some calls itself (kernel/pass.c). broke: the
	 * thread was taken in such a call, which the host's kernel makes again if it is made
	 * again. restart_here: a call of this kernel's own is made again here, as the thread
	 * would make it with restart_syscall, which is the host's on such a host.
	 */
	bool broke;
	bool restart_here;
	/*
	 * The calls the thread's seccomp filters may refuse, which never pass for it, a bit for
	 * each by its number, and all when that is every call. told: the host's thread knows.
	 */
	unsigned long pass_narrowed[HOSTED_NARROWED_WORDS];
	bool pass_all;
	bool pass_told;
	/* The thread is in a time namespace: its calls that name a time on its clock come here. */
	bool pass_timed;
	/* Where the host was told that the thread's id is cleared when it ends. */
	unsigned long pass_tid;
	/* What hosted_pass_changes said when the thread's call began. */
	unsigned long pass_changes;
	/* The seccomp filter the call is adding, as the thread gave it when the call began. */
	void *pass_filter;
	/*
	 * A file of the host's GPU (kernel/device.c) that the call is made again for, by the host's
	 * kernel: the host's number for it, the rights it passes with and the request, 0 for none.
	 */
	void *pass_device;
	unsigned long pass_object;
	unsigned long pass_device_rights;
	unsigned int pass_command;
	/* Where the host's own pages of the thread are (mm/host.c); 0 for none. */
	unsigned long host_pages;
	/*
	 * The address space the pages stay in after the task left it as it ended, until its host
	 * thread is gone from them (mm/host.c); NULL for none.
	 */
	struct mm_struct *host_mm;
};

/*
 * The pages the host writes a thread's extended state into: more than any area takes. The
 * largest is of a processor that multiplies matrices (AMX), about 11 KiB.
 */
#define HOSTED_EXTENDED_ORDER	2

#define HOSTED_EXTENDED_MOST	(PAGE_SIZE << HOSTED_EXTENDED_ORDER)

struct ksignal;
/* Makes the thread go on in the signal's handler. 0, or why the frame could not be made. */
int hosted_signal_frame(struct ksignal *signal, struct pt_regs *regs);

/* Make every register of `task`, the current one or one that is stopped, what its thread holds. */
void hosted_regs_whole(struct task_struct *task);
/* The same, and the thread will run on with what the caller writes to them. */
void hosted_regs_change(struct task_struct *task);
/* Where a task goes to run its guest process's code, and stays until the process ends. */
void hosted_guest(void) __attribute__((noreturn));

/* What a thread's leaving its code means on the host's processor (kernel/guest_<cpu>.c). */
struct hosted_left;
/* Whether a system call reads registers the host does not hand over with it. */
bool hosted_syscall_needs_registers(long number);
/* The thread left for a system call, whose number and arguments the host wrote. */
void hosted_syscall_enter(struct pt_regs *regs);
/* Has the thread make its system call again, or restart_syscall in its place. */
void hosted_syscall_again(struct pt_regs *regs, bool restart_block);
/* The thread did not leave for a system call. */
void hosted_no_syscall(struct pt_regs *regs);
/*
 * Has the thread make restart_syscall here, in place of the call a signal broke off, where the
 * host's kernel would carry it out itself (kernel/pass.c).
 */
void hosted_syscall_here(struct pt_regs *regs);
/*
 * The host's kernel carried out call `number` for the thread, and a signal broke it off with
 * `result`: the registers are as if the thread had made it here.
 */
void hosted_syscall_broken(struct pt_regs *regs, unsigned long number, unsigned long result);
/* What a signal's frame says of a touch of memory the kernel could not answer. */
void hosted_note_memory_fault(struct thread_struct *thread, unsigned long address,
			      unsigned int access, bool present);
/* An exception of the processor in the thread's code, which becomes a signal or a probe's. */
void hosted_guest_fault(struct pt_regs *regs, const struct hosted_left *left);

#define INIT_THREAD	{ }

#define task_pt_regs(task)	(&(task)->thread.regs)
#define KSTK_EIP(task)		instruction_pointer(task_pt_regs(task))
#define KSTK_ESP(task)		hosted_stack_of(task_pt_regs(task))

void start_thread(struct pt_regs *regs, unsigned long ip, unsigned long sp);

struct kernel_clone_args;
/* The registers of a guest process's new thread, a copy of its maker's (process_<cpu>.c). */
void hosted_fork_registers(struct thread_struct *thread, const struct kernel_clone_args *args);
/* A program takes the place of the one `task` ran: its thread pointers go with it. */
void hosted_thread_flush(struct task_struct *task);
unsigned long __get_wchan(struct task_struct *task);

#endif /* __ASSEMBLY__ */

#endif

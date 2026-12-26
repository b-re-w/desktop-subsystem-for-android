/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PROCESSOR_X86_64_H
#define _ASM_HOSTED_PROCESSOR_X86_64_H

/* The guest process's FS and GS bases, which follow its registers. */
#define HOSTED_THREAD_AFTER_REGS					\
	unsigned long fsbase;						\
	unsigned long gsbase;

/* struct pt_regs, then the FS base and the GS base. */
#define HOSTED_REGISTERS	23

/* What guest_debug gives a thread: DR0 to DR3, then DR7. */
#define HOSTED_DEBUG_WORDS	5

/*
 * The thread's last exception, as x86-64 numbers it and as a signal's frame shows it: the
 * vector (trap_nr), the error code, and for a page fault the address (cr2).
 *
 * A debugger's four breakpoints of the thread, as ptrace's DR0 to DR3 set them, and its DR7 as
 * it wrote it (ptrace_dr7). debug_status is what the thread's last debug exception said for the
 * debugger, as the bits of DR6 (its trap bits for these four). debug_given is what the thread's
 * host thread has in DR0 to DR3 and DR7 (kernel/hw_breakpoint_x86_64.c).
 */
#define HOSTED_THREAD_CPU						\
	unsigned long trap_nr;						\
	unsigned long error_code;					\
	unsigned long cr2;						\
	struct perf_event *ptrace_bps[4];				\
	unsigned long ptrace_dr7;					\
	unsigned long debug_status;					\
	unsigned long debug_given[HOSTED_DEBUG_WORDS];

#ifndef __ASSEMBLY__
struct pt_regs;
/* x86-64's trap flag stays set from one instruction to the next: nothing is set again. */
static inline void hosted_step_prepare(struct pt_regs *regs)
{
}

struct task_struct;
/* x86-64 has no pointer authentication: a thread has no keys to give its host thread. */
static inline void hosted_keys_prepare(struct task_struct *task)
{
}

/* Nor does its Linux let a program ask for tagged addresses here. */
static inline void hosted_tagged_prepare(struct task_struct *task)
{
}
#endif

#endif

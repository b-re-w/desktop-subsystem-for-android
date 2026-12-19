/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HW_BREAKPOINT_H
#define _ASM_HOSTED_HW_BREAKPOINT_H

/*
 * Breakpoints and watchpoints in a guest process's code: the four of an x86-64 processor, which
 * the host's compartment sets for the thread that runs the code (guest_debug). The kernel's own
 * code is host code, which no breakpoint of the guest's reaches.
 */

#include <linux/notifier.h>
#include <linux/types.h>

#define HBP_NUM			4

/* What one breakpoint watches: an address, and how it is touched and how many bytes there. */
struct arch_hw_breakpoint {
	unsigned long address;
	/* Its bits in DR7 beside the switch: the kind and the length, as x86-64 encodes them. */
	u8 kind;
	u8 len;
};

/* The kinds and lengths of DR7. An instruction breakpoint has length 1. */
#define HOSTED_BREAKPOINT_EXECUTE	0
#define HOSTED_BREAKPOINT_WRITE		1
#define HOSTED_BREAKPOINT_ACCESS	3
#define HOSTED_BREAKPOINT_LEN_1		0
#define HOSTED_BREAKPOINT_LEN_2		1
#define HOSTED_BREAKPOINT_LEN_8		2
#define HOSTED_BREAKPOINT_LEN_4		3

/* DR6: which breakpoint the code met, and that it ran one instruction with the trap flag. */
#define HOSTED_DR6_TRAPS	0xfUL
#define HOSTED_DR6_STEP		(1UL << 14)
/* What DR6 reads as with nothing said in it. */
#define HOSTED_DR6_FIXED	0xffff0ff0UL

/* The processor has the same four for instructions and for data. */
static inline int hw_breakpoint_slots(int type)
{
	return HBP_NUM;
}

struct perf_event;
struct perf_event_attr;
struct pt_regs;
struct task_struct;

int arch_check_bp_in_kernelspace(struct arch_hw_breakpoint *hw);
int hw_breakpoint_arch_parse(struct perf_event *bp, const struct perf_event_attr *attr,
			     struct arch_hw_breakpoint *hw);
int hw_breakpoint_exceptions_notify(struct notifier_block *unused, unsigned long val,
				    void *data);
int arch_install_hw_breakpoint(struct perf_event *bp);
void arch_uninstall_hw_breakpoint(struct perf_event *bp);
void hw_breakpoint_pmu_read(struct perf_event *bp);

/*
 * The thread's debug registers as they are to be: the breakpoints of the processor that runs
 * it. hosted_debug_give() has the host give them to the thread's host thread before it runs
 * its code, when they are not what it has.
 */
/*
 * A debug exception of the thread's code, with what the processor said of it (`status`, as
 * DR6's bits). True when it is told as a signal still: a step, or a breakpoint of a debugger's.
 */
#ifdef CONFIG_HAVE_HW_BREAKPOINT
bool hosted_debug_owed(struct task_struct *task);
void hosted_debug_give(struct task_struct *task);
bool hosted_debug_exception(struct pt_regs *regs, unsigned long *status);
#else
static inline bool hosted_debug_owed(struct task_struct *task) { return false; }
static inline void hosted_debug_give(struct task_struct *task) { }
static inline bool hosted_debug_exception(struct pt_regs *regs, unsigned long *status)
{
	return true;
}
#endif

struct perf_sample_data;
/* What a debugger's breakpoint does when the code meets it (kernel/ptrace.c). */
void hosted_ptrace_triggered(struct perf_event *bp, struct perf_sample_data *data,
			     struct pt_regs *regs);

#endif

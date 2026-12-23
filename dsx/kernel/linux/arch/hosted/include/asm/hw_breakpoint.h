/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HW_BREAKPOINT_H
#define _ASM_HOSTED_HW_BREAKPOINT_H

/*
 * Breakpoints and watchpoints in a guest process's code: those of the host's processor, which
 * the host's compartment sets for the thread that runs the code (guest_debug). The kernel's own
 * code is host code, which no breakpoint of the guest's reaches.
 */

#include <linux/notifier.h>
#include <linux/types.h>

/* struct arch_hw_breakpoint, and how many there are, as the processor has them. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/hw_breakpoint_arm64.h>
#else
#include <asm/hw_breakpoint_x86_64.h>
#endif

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
#ifdef CONFIG_HAVE_HW_BREAKPOINT
bool hosted_debug_owed(struct task_struct *task);
void hosted_debug_give(struct task_struct *task);

/*
 * Has the host give a stopped thread its debugger's breakpoints now, where the host may still
 * have none left when the thread runs (one whose own kernel gives them out): the debugger hears
 * -ENOSPC of it, as of a processor whose breakpoints are taken, and not that they are set.
 */
int hosted_debug_try(struct task_struct *task);
#else
static inline bool hosted_debug_owed(struct task_struct *task) { return false; }
static inline void hosted_debug_give(struct task_struct *task) { }
static inline int hosted_debug_try(struct task_struct *task) { return 0; }
#endif

struct perf_sample_data;
/* What a debugger's breakpoint does when the code meets it (kernel/ptrace_<cpu>.c). */
void hosted_ptrace_triggered(struct perf_event *bp, struct perf_sample_data *data,
			     struct pt_regs *regs);

#endif

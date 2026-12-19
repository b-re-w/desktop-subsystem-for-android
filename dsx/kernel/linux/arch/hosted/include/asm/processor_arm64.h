/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PROCESSOR_ARM64_H
#define _ASM_HOSTED_PROCESSOR_ARM64_H

/*
 * The guest process's thread pointers, which follow its registers: TPIDR_EL0, which the code
 * writes itself, and TPIDR2_EL0, which a processor with SME has.
 */
#define HOSTED_THREAD_AFTER_REGS					\
	unsigned long tp_value;						\
	unsigned long tp2_value;

/* struct pt_regs, then TPIDR_EL0 and TPIDR2_EL0. */
#define HOSTED_REGISTERS	38

/* The most breakpoints and watchpoints an ARM64 processor has. */
#define HOSTED_BREAKPOINTS_MOST	16
#define HOSTED_WATCHPOINTS_MOST	16

/*
 * What guest_debug gives a thread: each breakpoint's address and control (DBGBVR, DBGBCR), then
 * each watchpoint's (DBGWVR, DBGWCR), as many as HOSTED_*_MOST, in pairs.
 */
#define HOSTED_DEBUG_WORDS	(2 * (HOSTED_BREAKPOINTS_MOST + HOSTED_WATCHPOINTS_MOST))

/*
 * The thread's last exception as a signal's frame shows it (esr_context): what the processor
 * said of it (ESR, fault_code) and the address it was about (FAR, fault_address).
 *
 * A debugger's breakpoints and watchpoints of the thread, as ptrace's NT_ARM_HW_BREAK and
 * NT_ARM_HW_WATCH set them. debug_given is what the thread's host thread has
 * (kernel/hw_breakpoint_arm64.c).
 */
#define HOSTED_THREAD_CPU						\
	unsigned long fault_address;					\
	unsigned long fault_code;					\
	struct perf_event *ptrace_bps[HOSTED_BREAKPOINTS_MOST];		\
	struct perf_event *ptrace_wps[HOSTED_WATCHPOINTS_MOST];		\
	unsigned long debug_given[HOSTED_DEBUG_WORDS];

#ifndef __ASSEMBLY__
struct pt_regs;
/*
 * Does the system register instruction a program's code trapped on, as ARM64's Linux does for
 * the ID registers a program may read: the host processor's own values (kernel/cpu_arm64.c).
 * False when it is not one of those.
 */
bool hosted_emulate_system(struct pt_regs *regs, unsigned long esr);
#endif

#endif

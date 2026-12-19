/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HW_BREAKPOINT_ARM64_H
#define _ASM_HOSTED_HW_BREAKPOINT_ARM64_H

#include <linux/types.h>

/*
 * What one breakpoint or watchpoint watches, as ARM64 encodes it: the address its value register
 * holds (aligned to the processor's granule: 4 bytes for an instruction, 8 for data), and its
 * control register (on, for EL0 alone, which bytes, and for a watchpoint loads or stores).
 */
struct arch_hw_breakpoint {
	unsigned long address;
	u32 control;
	/* An instruction's breakpoint, or a watchpoint of data. */
	bool watch;
};

/* The parts of a control register. */
#define HOSTED_CONTROL_ON		(1U << 0)
/* Privilege mode control: EL0 alone. */
#define HOSTED_CONTROL_EL0		(2U << 1)
/* A watchpoint's loads (1), stores (2) or both, in bits 3 and 4. */
#define HOSTED_CONTROL_LOAD		(1U << 3)
#define HOSTED_CONTROL_STORE		(2U << 3)
#define HOSTED_CONTROL_BYTES_SHIFT	5
#define HOSTED_CONTROL_BYTES(control)	(((control) >> HOSTED_CONTROL_BYTES_SHIFT) & 0xff)

/* How many breakpoints and watchpoints the host's processor has (kernel/cpu_arm64.c). */
int hw_breakpoint_slots(int type);

struct pt_regs;

/*
 * A debug exception of the thread's code: a breakpoint, a watchpoint, or a step, with what the
 * processor said of it (its syndrome, and for a watchpoint the address that was touched). True
 * when it is told as a signal still: a step, or a breakpoint of a debugger's; `code` is the
 * signal's code then (TRAP_HWBKPT, TRAP_TRACE).
 */
#ifdef CONFIG_HAVE_HW_BREAKPOINT
bool hosted_debug_exception(struct pt_regs *regs, unsigned long syndrome, unsigned long address,
			    int *code);
#else
static inline bool hosted_debug_exception(struct pt_regs *regs, unsigned long syndrome,
					  unsigned long address, int *code)
{
	return true;
}
#endif

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_UPROBES_ARM64_H
#define _ASM_HOSTED_UPROBES_ARM64_H

#include <linux/types.h>

/*
 * ARM64's instructions are 4 bytes each. A probe is the breakpoint instruction with the number
 * ARM64's Linux gives probes (BRK #5), so a program's debugger tells it from its own.
 */
typedef u32 uprobe_opcode_t;
#define UPROBE_SWBP_INSN	0xd42000a0U
#define UPROBE_SWBP_INSN_SIZE	4

/*
 * The place an instruction is run from holds it, and after it the breakpoint that says it ran
 * (BRK #6), so the thread comes back without running one instruction at a time.
 */
#define HOSTED_UPROBE_BACK_INSN	0xd42000c0U
#define UPROBE_XOL_SLOT_BYTES	8

struct arch_uprobe {
	/* What was read at the probe: its instruction. */
	u32 insn;
	/* The instruction as it is run from its other place, and the breakpoint after it. */
	u32 ixol[2];
	/* The instruction is done by the kernel: one that counts from where it is. */
	bool simulate;
};

struct arch_uprobe_task {
	/* The thread's last exception before this one. */
	unsigned long fault_code;
};

#endif

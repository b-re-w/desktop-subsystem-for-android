/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_UPROBES_X86_64_H
#define _ASM_HOSTED_UPROBES_X86_64_H

#include <linux/types.h>

struct pt_regs;

/*
 * A probe in a program: its instruction gives way to a breakpoint, and is run from another
 * place, or done by the kernel, when a thread has come to it.
 */
typedef u8 uprobe_opcode_t;

#define UPROBE_SWBP_INSN	0xcc
#define UPROBE_SWBP_INSN_SIZE	1
/* Each place to run an instruction from has cache lines to itself. */
#define UPROBE_XOL_SLOT_BYTES	128

/* The longest instruction has 15 bytes. */
#define HOSTED_INSTRUCTION_MOST	16

struct arch_uprobe {
	/* What was read at the probe: its instruction, and what follows. */
	u8 insn[HOSTED_INSTRUCTION_MOST];
	/* The instruction as it is run from its other place. */
	u8 ixol[HOSTED_INSTRUCTION_MOST];
	u8 length;
	/* How the instruction is done (kernel/uprobes_x86_64.c). */
	u8 way;
	/* When a jump is taken, as the low four bits of x86-64's opcodes say it. */
	u8 condition;
	/* The register that holds where the next instruction is, for one that counts from there. */
	u8 scratch;
	/* Where a jump or a call goes, counted from the next instruction. */
	s32 distance;
};

struct arch_uprobe_task {
	/* What the thread had in the scratch register. */
	unsigned long scratch;
	/* The thread's last exception before this one. */
	unsigned long trap_nr;
	/* The thread ran one instruction at a time already, by its own will or a debugger's. */
	bool stepping;
	/* The instruction is one that repeats itself. */
	bool repeats;
};

/* The thread is to run on from where it is, as one instruction is not over after a step. */
bool hosted_uprobe_repeats(struct pt_regs *regs);

#endif

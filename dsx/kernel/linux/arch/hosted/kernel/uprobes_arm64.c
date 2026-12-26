// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Probes in programs, for ARM64's instructions.
 *
 * A thread that comes to a probe leaves its compartment at the probe's breakpoint (BRK #5). The
 * kernel tells who asked, and then the instruction the breakpoint stands for has to be done. One
 * that counts from where it is (a branch, ADR and ADRP, a load of a literal) is done by the
 * kernel. Any other is run by the thread itself, from a page of the process that is kept for
 * this, with a second breakpoint after it (BRK #6) that brings the thread back; the thread then
 * goes on after the probe. An instruction that cannot be run from elsewhere is not probed: one
 * that raises an exception on purpose, and the exclusive loads and stores, whose reservation the
 * breakpoint after them would lose.
 *
 * What the kernel writes there is code: the processors are brought to it (code_written).
 */

#include <linux/bitfield.h>
#include <linux/errno.h>
#include <linux/highmem.h>
#include <linux/mm.h>
#include <linux/notifier.h>
#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/uaccess.h>
#include <linux/uprobes.h>

#include <asm/host.h>
#include <asm/processor.h>

/* The length of every instruction. */
#define INSTRUCTION		4

/* What fault_code holds while the instruction runs from its other place: no exception. */
#define NO_FAULT		(~0UL)

/* The kinds of instruction, by a mask of their fixed bits and the value of those bits. */
#define IS(insn, mask, value)	(((insn) & (mask)) == (value))

#define B_OR_BL(insn)		IS(insn, 0x7c000000, 0x14000000)
#define BL(insn)		IS(insn, 0xfc000000, 0x94000000)
#define B_COND(insn)		IS(insn, 0xff000010, 0x54000000)
#define CB(insn)		IS(insn, 0x7e000000, 0x34000000)
#define TB(insn)		IS(insn, 0x7e000000, 0x36000000)
#define ADR_OR_ADRP(insn)	IS(insn, 0x1f000000, 0x10000000)
#define BR(insn)		IS(insn, 0xfffffc1f, 0xd61f0000)
#define BLR(insn)		IS(insn, 0xfffffc1f, 0xd63f0000)
#define RET(insn)		IS(insn, 0xfffffc1f, 0xd65f0000)
/* A load of a literal: LDR of 32 or 64 bits, LDRSW, PRFM, or of a vector register (bit 26). */
#define LITERAL(insn)		IS(insn, 0x3b000000, 0x18000000)
/* SVC, HVC, SMC, BRK, HLT and the rest that raise an exception on purpose. */
#define EXCEPTION(insn)		IS(insn, 0xff000000, 0xd4000000)
/* The branches to a register, with or without pointer authentication. */
#define BRANCH_REG(insn)	IS(insn, 0xfe000000, 0xd6000000)
#define EXCLUSIVE(insn)		IS(insn, 0x3f000000, 0x08000000)

/* A field of `insn`, `bits` long from bit `shift`, with its sign. */
static s64 signed_field(u32 insn, unsigned int shift, unsigned int bits)
{
	return sign_extend64(insn >> shift, bits - 1);
}

int arch_uprobe_analyze_insn(struct arch_uprobe *probe, struct mm_struct *mm,
			     unsigned long addr)
{
	u32 insn = le32_to_cpu(probe->insn);

	if (!IS_ALIGNED(addr, INSTRUCTION))
		return -EINVAL;
	probe->simulate = false;
	if (B_OR_BL(insn) || B_COND(insn) || CB(insn) || TB(insn) || ADR_OR_ADRP(insn) ||
	    BR(insn) || BLR(insn) || RET(insn)) {
		probe->simulate = true;
		return 0;
	}
	if (LITERAL(insn)) {
		/* Of a general register, or a prefetch; a vector register's is not done here. */
		if (insn & BIT(26))
			return -EINVAL;
		probe->simulate = true;
		return 0;
	}
	if (EXCEPTION(insn) || BRANCH_REG(insn) || EXCLUSIVE(insn))
		return -EINVAL;
	probe->ixol[0] = probe->insn;
	probe->ixol[1] = cpu_to_le32(HOSTED_UPROBE_BACK_INSN);
	return 0;
}

/* Register `number` of an instruction, which is the zero register at 31. */
static u64 reg_read(struct pt_regs *regs, unsigned int number)
{
	return number == 31 ? 0 : regs->regs[number];
}

static void reg_write(struct pt_regs *regs, unsigned int number, u64 value)
{
	if (number != 31)
		regs->regs[number] = value;
}

/* Whether condition `cond` of B.cond holds for the flags of `pstate`. */
static bool holds(unsigned int cond, u64 pstate)
{
	bool n = pstate & PSR_N_BIT, z = pstate & PSR_Z_BIT;
	bool c = pstate & PSR_C_BIT, v = pstate & PSR_V_BIT;
	bool result;

	switch (cond >> 1) {
	case 0: result = z; break;
	case 1: result = c; break;
	case 2: result = n; break;
	case 3: result = v; break;
	case 4: result = c && !z; break;
	case 5: result = n == v; break;
	case 6: result = n == v && !z; break;
	default: result = true; break;
	}
	/* The odd conditions are the even ones turned round, but for AL and NV, which always hold. */
	if ((cond & 1) && cond != 0xf)
		result = !result;
	return result;
}

/* Loads the literal of `insn` at `at` into its register. False when it cannot be read. */
static bool literal(struct pt_regs *regs, u32 insn, unsigned long at)
{
	unsigned int rt = insn & 0x1f;
	unsigned int opc = insn >> 30;
	u64 wide;
	u32 narrow;

	switch (opc) {
	case 0:		/* LDR of 32 bits, which clears the top half. */
		if (copy_from_user(&narrow, (void __user *)at, sizeof(narrow)))
			return false;
		reg_write(regs, rt, narrow);
		return true;
	case 1:		/* LDR of 64 bits. */
		if (copy_from_user(&wide, (void __user *)at, sizeof(wide)))
			return false;
		reg_write(regs, rt, wide);
		return true;
	case 2:		/* LDRSW. */
		if (copy_from_user(&narrow, (void __user *)at, sizeof(narrow)))
			return false;
		reg_write(regs, rt, (s64)(s32)narrow);
		return true;
	}
	/* PRFM only says what may be read soon. */
	return true;
}

/* Does the instruction at the probe as the processor would, where it is. */
static void simulate(struct arch_uprobe *probe, struct pt_regs *regs)
{
	u32 insn = le32_to_cpu(probe->insn);
	unsigned long pc = regs->pc, next = pc + INSTRUCTION;
	unsigned int rt = insn & 0x1f;
	u64 target;

	if (B_OR_BL(insn)) {
		if (BL(insn))
			regs->regs[30] = next;
		next = pc + (signed_field(insn, 0, 26) * 4);
	} else if (B_COND(insn)) {
		if (holds(insn & 0xf, regs->pstate))
			next = pc + (signed_field(insn, 5, 19) * 4);
	} else if (CB(insn)) {
		u64 value = reg_read(regs, rt);

		if (!(insn & BIT(31)))
			value = (u32)value;
		if ((value == 0) != !!(insn & BIT(24)))
			next = pc + (signed_field(insn, 5, 19) * 4);
	} else if (TB(insn)) {
		unsigned int bit = ((insn >> 31) << 5) | ((insn >> 19) & 0x1f);
		bool set = reg_read(regs, rt) & BIT_ULL(bit);

		if (set == !!(insn & BIT(24)))
			next = pc + (signed_field(insn, 5, 14) * 4);
	} else if (ADR_OR_ADRP(insn)) {
		s64 offset = (signed_field(insn, 5, 19) * 4) | ((insn >> 29) & 0x3);

		if (insn & BIT(31))
			target = (pc & ~0xfffUL) + offset * 4096;
		else
			target = pc + offset;
		reg_write(regs, rt, target);
	} else if (BR(insn) || BLR(insn) || RET(insn)) {
		target = reg_read(regs, (insn >> 5) & 0x1f);
		if (BLR(insn))
			regs->regs[30] = next;
		next = target;
	} else if (LITERAL(insn)) {
		if (!literal(regs, insn, pc + (signed_field(insn, 5, 19) * 4))) {
			force_sig_fault(SIGSEGV, SEGV_MAPERR,
					(void __user *)(pc + (signed_field(insn, 5, 19) * 4)));
			return;
		}
	}
	regs->pc = next;
}

bool arch_uprobe_skip_sstep(struct arch_uprobe *probe, struct pt_regs *regs)
{
	if (!probe->simulate)
		return false;
	simulate(probe, regs);
	return true;
}

/*
 * Where the probe's breakpoint is. A breakpoint instruction of ARM64 leaves the thread at itself,
 * not after it as on x86-64, so it is where the thread is.
 */
unsigned long uprobe_get_swbp_addr(struct pt_regs *regs)
{
	return instruction_pointer(regs);
}

/* Sends the thread to the instruction's other place, for that one instruction. */
int arch_uprobe_pre_xol(struct arch_uprobe *probe, struct pt_regs *regs)
{
	struct uprobe_task *task = current->utask;

	task->autask.fault_code = current->thread.fault_code;
	current->thread.fault_code = NO_FAULT;
	regs->pc = task->xol_vaddr;
	return 0;
}

/* The instruction ran, and the breakpoint after it brought the thread back: it goes on. */
int arch_uprobe_post_xol(struct arch_uprobe *probe, struct pt_regs *regs)
{
	struct uprobe_task *task = current->utask;

	current->thread.fault_code = task->autask.fault_code;
	regs->pc = task->vaddr + INSTRUCTION;
	return 0;
}

/*
 * The instruction had an exception of its own, or the thread ends: it is at the probe again, not
 * past it. What the processor said of the exception stays, as the signal's handler reads it.
 */
void arch_uprobe_abort_xol(struct arch_uprobe *probe, struct pt_regs *regs)
{
	if (current->thread.fault_code == NO_FAULT)
		current->thread.fault_code = current->utask->autask.fault_code;
	regs->pc = current->utask->vaddr;
}

bool arch_uprobe_xol_was_trapped(struct task_struct *task)
{
	return task->thread.fault_code != NO_FAULT;
}

/* The exceptions come to the probes from where a guest process's are taken (guest_arm64.c). */
int arch_uprobe_exception_notify(struct notifier_block *self, unsigned long value, void *data)
{
	return NOTIFY_DONE;
}

/* At a function's first instruction: it will return to `trampoline`. Where it would have. */
unsigned long arch_uretprobe_hijack_return_addr(unsigned long trampoline, struct pt_regs *regs)
{
	unsigned long returns_to = regs->regs[30];

	regs->regs[30] = trampoline;
	return returns_to;
}

/* Whether the function of `ret` has not returned yet: its frame is still on the stack. */
bool arch_uretprobe_is_alive(struct return_instance *ret, enum rp_check when,
			     struct pt_regs *regs)
{
	if (when == RP_CHECK_CHAIN_CALL)
		return regs->sp <= ret->stack;
	return regs->sp < ret->stack;
}

/* The instruction and the breakpoint after it, in the page they run from. */
void arch_uprobe_copy_ixol(struct page *page, unsigned long vaddr, void *src, unsigned long len)
{
	void *kaddr = kmap_local_page(page);
	void *at = kaddr + (vaddr & ~PAGE_MASK);

	memcpy(at, src, len);
	hosted_host->code_written((unsigned long)at, len);
	kunmap_local(kaddr);
}

/* The probe's breakpoint, or the instruction again, written into the program's page. */
static int written(struct vm_area_struct *vma, unsigned long vaddr, int error)
{
	struct page *page;

	if (error < 0)
		return error;
	if (get_user_pages_remote(vma->vm_mm, vaddr, 1, FOLL_FORCE, &page, NULL) == 1) {
		void *kaddr = kmap_local_page(page);

		hosted_host->code_written((unsigned long)kaddr + (vaddr & ~PAGE_MASK),
					  UPROBE_SWBP_INSN_SIZE);
		kunmap_local(kaddr);
		put_page(page);
	}
	return error;
}

int set_swbp(struct arch_uprobe *probe, struct vm_area_struct *vma, unsigned long vaddr)
{
	return written(vma, vaddr,
		       uprobe_write_opcode(probe, vma, vaddr, UPROBE_SWBP_INSN, true));
}

int set_orig_insn(struct arch_uprobe *probe, struct vm_area_struct *vma, unsigned long vaddr)
{
	return written(vma, vaddr,
		       uprobe_write_opcode(probe, vma, vaddr,
					   *(uprobe_opcode_t *)&probe->insn, false));
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Probes in programs, for x86-64's instructions.
 *
 * A thread that comes to a probe leaves its compartment at the breakpoint. The kernel tells
 * who asked, and then the instruction the breakpoint stands for has to be done. A jump or a
 * call to a place counted from here is done by the kernel. Any other instruction is run by the
 * thread itself, from a page of the process that is kept for this, with the trap flag set so
 * that it leaves again right after. What tells the instruction where it is, is then put right:
 * the address the thread goes on at, the one a call left on the stack, and, for an instruction
 * that names memory by its distance, a register that takes the place of the instruction's own.
 *
 * Which bytes are what in an instruction, the kernel's own reader of x86-64's instructions says
 * (instructions_x86_64.c).
 */

#include <linux/build_bug.h>
#include <linux/dax.h>
#include <linux/err.h>
#include <linux/errno.h>
#include <linux/fs.h>
#include <linux/gfp.h>
#include <linux/highmem.h>
#include <linux/kdebug.h>
#include <linux/kernel.h>
#include <linux/notifier.h>
#include <linux/pagemap.h>
#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include <linux/uprobes.h>

#include <asm/insn.h>
#include <asm/processor.h>
#include <asm/processor-flags.h>

/* How an instruction is done. */
enum {
	/* By the thread, which then goes on at the next instruction. */
	WAY_STEP,
	/* The same, and it may be there again after a step: it repeats itself. */
	WAY_REPEAT,
	/* By the thread, which then goes on where a register, memory or the stack said. */
	WAY_AWAY,
	/* The same, and it left the address after itself on the stack. */
	WAY_CALL_AWAY,
	/* By the kernel: nothing, a jump, a jump if the flags say so, and a call. */
	WAY_NOTHING,
	WAY_JUMP,
	WAY_JUMP_IF,
	WAY_CALL,
};

/* No scratch register. */
#define NONE		0xff

/* No exception has this number: the thread has had none since it set out. */
#define NO_TRAP		(~0UL)

#define PREFIX_OPERAND	0x66
#define PREFIX_ADDRESS	0x67

static bool has_prefix(struct insn *insn, u8 wanted)
{
	insn_byte_t prefix;
	int at;

	for_each_insn_prefix(insn, at, prefix)
		if (prefix == wanted)
			return true;
	return false;
}

/*
 * How the instruction is done, or an error for one that is left alone: a system call, whose way
 * back would lead to the wrong place, and what uses the trap flag or hides from it.
 */
static int way_of(struct insn *insn)
{
	u8 first = insn->opcode.bytes[0], second = insn->opcode.bytes[1];
	u8 kind = X86_MODRM_REG(insn->modrm.bytes[0]);
	bool jumps = false;
	int way = WAY_STEP;

	if (insn_is_rex2(insn))
		return -ENOEXEC;
	if (insn_is_avx_or_xop(insn))
		return WAY_STEP;
	if (insn_masking_exception(insn))
		return -ENOEXEC;

	switch (first) {
	case 0x0f:
		switch (second) {
		case 0x05:			/* syscall */
		case 0x34:			/* sysenter */
			return -ENOEXEC;
		case 0x1f:			/* nop, of any length */
			return WAY_NOTHING;
		case 0x80 ... 0x8f:
			way = WAY_JUMP_IF;
			jumps = true;
			break;
		}
		break;
	case 0x6c ... 0x6f:			/* ins, outs */
	case 0xa4 ... 0xa7:			/* movs, cmps */
	case 0xaa ... 0xaf:			/* stos, lods, scas */
		if (has_prefix(insn, 0xf2) || has_prefix(insn, 0xf3))
			way = WAY_REPEAT;
		break;
	case 0x70 ... 0x7f:
		way = WAY_JUMP_IF;
		jumps = true;
		break;
	case 0x90:
		/* With a prefix it is another instruction: xchg with r8, or pause. */
		if (!insn->rex_prefix.nbytes && !insn->prefixes.nbytes)
			way = WAY_NOTHING;
		break;
	case 0x9c:				/* pushf */
	case 0x9d:				/* popf */
	case 0xca:				/* ret to another segment */
	case 0xcb:
	case 0xcc:				/* int3 */
	case 0xcd:				/* int */
	case 0xcf:				/* iret */
	case 0xe0 ... 0xe3:			/* loop, jrcxz */
	case 0xf1:				/* int1 */
		return -ENOEXEC;
	case 0xc2:				/* ret */
	case 0xc3:
		way = WAY_AWAY;
		jumps = true;
		break;
	case 0xc7:
		if (insn->modrm.bytes[0] == 0xf8)	/* xbegin */
			return -ENOEXEC;
		break;
	case 0xe8:
		way = WAY_CALL;
		jumps = true;
		break;
	case 0xe9:
	case 0xeb:
		way = WAY_JUMP;
		jumps = true;
		break;
	case 0xff:
		switch (kind) {
		case 2:
			way = WAY_CALL_AWAY;
			jumps = true;
			break;
		case 4:
			way = WAY_AWAY;
			jumps = true;
			break;
		case 3:				/* to another segment */
		case 5:
			return -ENOEXEC;
		}
		break;
	}
	/* Processors do not agree on what a jump with this prefix is, unless REX.W undoes it. */
	if (jumps && has_prefix(insn, PREFIX_OPERAND) && !X86_REX_W(insn->rex_prefix.bytes[0]))
		return -ENOEXEC;
	return way;
}

/*
 * An instruction that names memory by its distance from the next one is made to count from a
 * register instead: one it does not use otherwise. Those it names are in its ModRM byte and, for
 * the newer ones, in its prefix. Those it uses without naming them are none of the three here,
 * save RBX in one that names no second register (cmpxchg16b), which gets RSI.
 */
static int count_from_register(struct arch_uprobe *probe, struct insn *insn)
{
	static const u8 choice[] = { 6, 7, 3 };		/* RSI, RDI, RBX */
	unsigned int rex = insn_offset_rex_prefix(insn);
	unsigned int vex = insn_offset_vex_prefix(insn);
	u8 named = X86_MODRM_REG(insn->modrm.bytes[0]);
	u8 also = NONE;
	unsigned int at;

	if (has_prefix(insn, PREFIX_ADDRESS))
		return -ENOEXEC;
	if (insn->vex_prefix.nbytes == 2)
		also = ~probe->insn[vex + 1] >> 3 & 7;
	else if (insn->vex_prefix.nbytes > 2)
		also = ~probe->insn[vex + 2] >> 3 & 7;

	for (at = 0; choice[at] == named || choice[at] == also; at++)
		;
	probe->scratch = choice[at];

	/* The register is one of the first eight: the bit that would make it another is cleared. */
	if (insn->rex_prefix.nbytes)
		probe->ixol[rex] &= ~0x01;
	if (insn->vex_prefix.nbytes > 2)
		probe->ixol[vex + 1] |= 0x20;
	probe->ixol[insn_offset_modrm(insn)] = 0x80 | named << 3 | probe->scratch;
	return 0;
}

int arch_uprobe_analyze_insn(struct arch_uprobe *probe, struct mm_struct *mm,
			     unsigned long address)
{
	struct insn insn;
	int way;

	if (insn_decode(&insn, probe->insn, sizeof(probe->insn), INSN_MODE_64) < 0)
		return -ENOEXEC;
	way = way_of(&insn);
	if (way < 0)
		return way;

	BUILD_BUG_ON(sizeof(probe->ixol) != sizeof(probe->insn));
	memcpy(probe->ixol, probe->insn, sizeof(probe->ixol));
	probe->length = insn.length;
	probe->way = way;
	probe->scratch = NONE;
	probe->condition = insn.opcode.bytes[insn.opcode.bytes[0] == 0x0f] & 0x0f;
	probe->distance = insn.immediate.value;
	if (way != WAY_NOTHING && insn_rip_relative(&insn))
		return count_from_register(probe, &insn);
	return 0;
}

static unsigned long *scratch_of(struct arch_uprobe *probe, struct pt_regs *regs)
{
	switch (probe->scratch) {
	case 3:
		return &regs->bx;
	case 6:
		return &regs->si;
	case 7:
		return &regs->di;
	}
	return NULL;
}

/* Whether a jump with this condition is taken. The lowest bit turns the others' meaning round. */
static bool taken(u8 condition, unsigned long flags)
{
	bool less = !(flags & X86_EFLAGS_SF) != !(flags & X86_EFLAGS_OF);
	bool holds = false;

	switch (condition >> 1) {
	case 0:
		holds = flags & X86_EFLAGS_OF;
		break;
	case 1:
		holds = flags & X86_EFLAGS_CF;
		break;
	case 2:
		holds = flags & X86_EFLAGS_ZF;
		break;
	case 3:
		holds = flags & (X86_EFLAGS_CF | X86_EFLAGS_ZF);
		break;
	case 4:
		holds = flags & X86_EFLAGS_SF;
		break;
	case 5:
		holds = flags & X86_EFLAGS_PF;
		break;
	case 6:
		holds = less;
		break;
	case 7:
		holds = less || (flags & X86_EFLAGS_ZF);
		break;
	}
	return holds != (condition & 1);
}

/* The thread ran one instruction at a time, and one is done. */
static void stepped(struct pt_regs *regs)
{
	force_sig_fault(SIGTRAP, TRAP_TRACE, (void __user *)regs->ip);
}

/* Does the instruction, with the thread at it, if it is one that the kernel does. */
bool arch_uprobe_skip_sstep(struct arch_uprobe *probe, struct pt_regs *regs)
{
	unsigned long next = regs->ip + probe->length;

	switch (probe->way) {
	case WAY_NOTHING:
		break;
	case WAY_JUMP_IF:
		if (!taken(probe->condition, regs->flags))
			break;
		fallthrough;
	case WAY_JUMP:
		next += probe->distance;
		break;
	case WAY_CALL: {
		unsigned long sp = regs->sp - sizeof(next);

		/* Without room on the stack the call has not happened, as without a probe. */
		if (copy_to_user((void __user *)sp, &next, sizeof(next))) {
			force_sig_fault(SIGSEGV, SEGV_MAPERR, (void __user *)sp);
			return true;
		}
		regs->sp = sp;
		next += probe->distance;
		break;
	}
	default:
		return false;
	}
	regs->ip = next;
	if (regs->flags & X86_EFLAGS_TF)
		stepped(regs);
	return true;
}

/* Sends the thread to the instruction's other place, for that one instruction. */
int arch_uprobe_pre_xol(struct arch_uprobe *probe, struct pt_regs *regs)
{
	struct arch_uprobe_task *kept = &current->utask->autask;
	unsigned long *scratch = scratch_of(probe, regs);

	if (scratch) {
		kept->scratch = *scratch;
		*scratch = current->utask->vaddr + probe->length;
	}
	kept->trap_nr = current->thread.trap_nr;
	current->thread.trap_nr = NO_TRAP;
	kept->stepping = regs->flags & X86_EFLAGS_TF;
	kept->repeats = probe->way == WAY_REPEAT;
	regs->flags |= X86_EFLAGS_TF;
	regs->ip = current->utask->xol_vaddr;
	return 0;
}

static void as_before(struct arch_uprobe *probe, struct pt_regs *regs)
{
	struct arch_uprobe_task *kept = &current->utask->autask;
	unsigned long *scratch = scratch_of(probe, regs);

	if (scratch)
		*scratch = kept->scratch;
	if (!kept->stepping)
		regs->flags &= ~X86_EFLAGS_TF;
}

/* The instruction is done: what it knows of where it was is put right. */
int arch_uprobe_post_xol(struct arch_uprobe *probe, struct pt_regs *regs)
{
	struct uprobe_task *task = current->utask;
	unsigned long next = task->vaddr + probe->length;

	as_before(probe, regs);
	current->thread.trap_nr = task->autask.trap_nr;
	switch (probe->way) {
	case WAY_CALL_AWAY:
		if (copy_to_user((void __user *)regs->sp, &next, sizeof(next)))
			return -EFAULT;
		break;
	case WAY_AWAY:
		break;
	default:
		regs->ip += task->vaddr - task->xol_vaddr;
	}
	if (task->autask.stepping)
		stepped(regs);
	return 0;
}

bool hosted_uprobe_repeats(struct pt_regs *regs)
{
	struct uprobe_task *task = current->utask;

	return task && task->active_uprobe && task->autask.repeats &&
	       regs->ip == task->xol_vaddr;
}

/* The instruction had an exception of its own: the thread is at the probe again, not past it. */
void arch_uprobe_abort_xol(struct arch_uprobe *probe, struct pt_regs *regs)
{
	as_before(probe, regs);
	regs->ip = current->utask->vaddr;
}

bool arch_uprobe_xol_was_trapped(struct task_struct *task)
{
	return task->thread.trap_nr != NO_TRAP;
}

/* The exceptions come to the probes from where a guest process's are taken (guest.c). */
int arch_uprobe_exception_notify(struct notifier_block *self, unsigned long value, void *data)
{
	return NOTIFY_DONE;
}

/* At a function's first instruction: it will return to `trampoline`. Where it would have. */
unsigned long arch_uretprobe_hijack_return_addr(unsigned long trampoline, struct pt_regs *regs)
{
	unsigned long __user *place = (unsigned long __user *)regs->sp;
	unsigned long returns_to;

	if (copy_from_user(&returns_to, place, sizeof(returns_to)))
		return -1;
	if (returns_to == trampoline)
		return returns_to;
	if (copy_to_user(place, &trampoline, sizeof(trampoline))) {
		/* A part of the address may be there, which is no address to return to. */
		force_sig_fault(SIGSEGV, SEGV_ACCERR, place);
		return -1;
	}
	return returns_to;
}

/*
 * Whether the function of `ret` has not returned yet: its return address is still on the stack.
 * A function that another jumped to at its end has its return address at the same place.
 */
bool arch_uretprobe_is_alive(struct return_instance *ret, enum rp_check when,
			     struct pt_regs *regs)
{
	if (when == RP_CHECK_CHAIN_CALL)
		return regs->sp <= ret->stack;
	return regs->sp < ret->stack;
}

/* asm/kdebug.h says what this is for. */
#undef read_mapping_page
struct page *hosted_read_file_page(struct address_space *mapping, pgoff_t index,
				   struct file *file)
{
	loff_t at = (loff_t)index << PAGE_SHIFT;
	struct page *page;
	ssize_t got;

	if (!dax_mapping(mapping))
		return read_mapping_page(mapping, index, file);
	if (!file)
		return ERR_PTR(-EIO);
	page = alloc_page(GFP_KERNEL | __GFP_ZERO);
	if (!page)
		return ERR_PTR(-ENOMEM);
	got = kernel_read(file, page_address(page), PAGE_SIZE, &at);
	if (got <= 0) {
		__free_page(page);
		return ERR_PTR(got ? got : -EIO);
	}
	return page;
}

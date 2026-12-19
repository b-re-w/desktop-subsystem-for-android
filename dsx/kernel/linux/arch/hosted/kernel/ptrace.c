// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a debugger does to a guest process beyond the kernel's common requests: it reads and
 * writes the registers of a stopped thread, in the layouts x86-64 debuggers know, and has the
 * thread run one instruction at a time.
 */

#include <linux/array_size.h>
#include <linux/build_bug.h>
#include <linux/elf.h>
#include <linux/errno.h>
#include <linux/gfp.h>
#include <linux/mm.h>
#include <linux/ptrace.h>
#include <linux/regset.h>
#include <linux/sched.h>
#include <linux/stddef.h>
#include <linux/string.h>
#include <linux/uaccess.h>

#include <asm/host.h>
#include <asm/prctl.h>
#include <asm/processor.h>
#include <asm/processor-flags.h>
#include <asm/sigcontext.h>
#include <asm/user.h>

#define WORD			sizeof(unsigned long)
#define REGISTERS		(sizeof(struct user_regs_struct) / WORD)
#define PLACE(name)		offsetof(struct user_regs_struct, name)

/* The flags a debugger may change: those a program can, and the nested task flag. */
#define FLAGS_OF_DEBUGGER	(X86_EFLAGS_CF | X86_EFLAGS_PF | X86_EFLAGS_AF | \
				 X86_EFLAGS_ZF | X86_EFLAGS_SF | X86_EFLAGS_TF | \
				 X86_EFLAGS_DF | X86_EFLAGS_OF | X86_EFLAGS_RF | \
				 X86_EFLAGS_AC | X86_EFLAGS_NT)

/*
 * A debugger's registers start with struct pt_regs and the FS and GS bases, in the order the
 * thread keeps them. The four selectors after them mean nothing to 64-bit code, and a guest
 * process has them at 0.
 */
static unsigned long *kept(struct task_struct *task, unsigned long place)
{
	BUILD_BUG_ON(PLACE(fs_base) != sizeof(struct pt_regs));
	BUILD_BUG_ON(PLACE(gs_base) != PLACE(fs_base) + WORD);
	BUILD_BUG_ON(PLACE(ds) != PLACE(gs_base) + WORD);
	BUILD_BUG_ON(PLACE(orig_ax) != offsetof(struct pt_regs, orig_ax));
	BUILD_BUG_ON(offsetof(struct thread_struct, fsbase) !=
		     offsetof(struct thread_struct, regs) + sizeof(struct pt_regs));

	return (unsigned long *)((char *)&task->thread + offsetof(struct thread_struct, regs) +
				 place);
}

static unsigned long register_read(struct task_struct *task, unsigned long place)
{
	unsigned long value;

	if (place >= PLACE(ds))
		return 0;
	value = *kept(task, place);
	/* The program has not set the flag that makes it run one instruction at a time. */
	if (place == PLACE(flags) && task->thread.stepped)
		value &= ~X86_EFLAGS_TF;
	return value;
}

static int register_write(struct task_struct *task, unsigned long place, unsigned long value)
{
	struct thread_struct *thread = &task->thread;

	switch (place) {
	case PLACE(cs):
	case PLACE(ss):
		/* A guest process has one code and one stack segment. */
		return value == *kept(task, place) ? 0 : -EIO;
	case PLACE(ds):
	case PLACE(es):
	case PLACE(fs):
	case PLACE(gs):
		return value ? -EIO : 0;
	case PLACE(fs_base):
	case PLACE(gs_base):
		if (value >= TASK_SIZE_MAX)
			return -EIO;
		break;
	case PLACE(flags):
		/* A debugger that sets the flag itself has it stay when the stepping ends. */
		if (value & X86_EFLAGS_TF)
			thread->stepped = false;
		else if (thread->stepped)
			value |= X86_EFLAGS_TF;
		value = (thread->regs.flags & ~FLAGS_OF_DEBUGGER) | (value & FLAGS_OF_DEBUGGER);
		break;
	}
	hosted_regs_change(task);
	*kept(task, place) = value;
	return 0;
}

static int general_get(struct task_struct *task, const struct user_regset *regset,
		       struct membuf to)
{
	unsigned long place;

	hosted_regs_whole(task);
	for (place = 0; to.left; place += WORD)
		membuf_store(&to, register_read(task, place));
	return 0;
}

static int general_set(struct task_struct *task, const struct user_regset *regset,
		       unsigned int place, unsigned int count,
		       const void *from_kernel, const void __user *from_user)
{
	hosted_regs_whole(task);
	while (count >= WORD) {
		unsigned long value;
		int error = user_regset_copyin(&place, &count, &from_kernel, &from_user, &value,
					       place, place + WORD);

		if (!error)
			error = register_write(task, place - WORD, value);
		if (error)
			return error;
	}
	return 0;
}

/* The parts of an XSAVE area that the first part holds, by their bits in its header. */
#define PART_X87		BIT(0)
#define PART_SSE		BIT(1)
#define PART_AVX		BIT(2)
/* The control words a processor starts with. */
#define X87_CONTROL		0x37f
#define SSE_CONTROL		0x1f80

static unsigned long *parts_of(unsigned long area)
{
	return (unsigned long *)(area + sizeof(struct user_i387_struct));
}

/*
 * The thread's extended state in pages of its own, or 0. What the area does not hold has the
 * value a processor starts with, and is written out: a debugger reads the first part without
 * the header that says so.
 */
static unsigned long extended_read(struct task_struct *task, unsigned long *length)
{
	unsigned long area, parts, held;
	struct user_i387_struct *first;

	if (!task->thread.guest)
		return 0;
	area = __get_free_pages(GFP_KERNEL | __GFP_ZERO, HOSTED_EXTENDED_ORDER);
	if (!area)
		return 0;
	*length = hosted_host->guest_extended(task->thread.guest, __pa(area),
					      HOSTED_EXTENDED_MOST, &parts);
	if (*length < sizeof(struct _fpstate_64) + sizeof(struct _header)) {
		free_pages(area, HOSTED_EXTENDED_ORDER);
		return 0;
	}
	first = (struct user_i387_struct *)area;
	held = *parts_of(area);
	if (!(held & PART_X87)) {
		memset(first, 0, offsetof(struct user_i387_struct, mxcsr));
		memset(first->st_space, 0, sizeof(first->st_space));
		first->cwd = X87_CONTROL;
	}
	if (!(held & PART_SSE))
		memset(first->xmm_space, 0, sizeof(first->xmm_space));
	if (!(held & (PART_SSE | PART_AVX)))
		first->mxcsr = SSE_CONTROL;
	/* Where a debugger looks for the parts the processor keeps: the bytes it leaves alone. */
	memset(first->padding, 0, sizeof(first->padding));
	*(unsigned long *)(area + offsetof(struct _fpstate_64, sw_reserved)) = parts;
	return area;
}

static int extended_get(struct task_struct *task, const struct user_regset *regset,
			struct membuf to)
{
	unsigned long length, area = extended_read(task, &length);

	if (!area)
		return -EIO;
	membuf_write(&to, (void *)area, min(length, (unsigned long)regset->n * regset->size));
	free_pages(area, HOSTED_EXTENDED_ORDER);
	return to.left;
}

static int extended_set(struct task_struct *task, const struct user_regset *regset,
			unsigned int place, unsigned int count,
			const void *from_kernel, const void __user *from_user)
{
	unsigned long length, area = extended_read(task, &length);
	int error;

	if (!area)
		return -EIO;
	error = user_regset_copyin(&place, &count, &from_kernel, &from_user, (void *)area, 0,
				   regset->n * regset->size);
	if (!error) {
		/* Only the first part was given, and it holds these two whole. */
		if (regset->n * regset->size == sizeof(struct user_i387_struct))
			*parts_of(area) |= PART_X87 | PART_SSE;
		if (!hosted_host->guest_set_extended(task->thread.guest, __pa(area), length))
			error = -EINVAL;
	}
	free_pages(area, HOSTED_EXTENDED_ORDER);
	return error;
}

enum { GENERAL, FLOATING_POINT, EXTENDED };

static struct user_regset regsets[] = {
	[GENERAL] = {
		USER_REGSET_NOTE_TYPE(PRSTATUS),
		.n = REGISTERS,
		.size = WORD,
		.align = WORD,
		.regset_get = general_get,
		.set = general_set,
	},
	[FLOATING_POINT] = {
		USER_REGSET_NOTE_TYPE(PRFPREG),
		.n = sizeof(struct user_i387_struct) / WORD,
		.size = WORD,
		.align = WORD,
		.regset_get = extended_get,
		.set = extended_set,
	},
	[EXTENDED] = {
		USER_REGSET_NOTE_TYPE(X86_XSTATE),
		/* .n is the host's to say: see task_user_regset_view(). */
		.size = WORD,
		.align = WORD,
		.regset_get = extended_get,
		.set = extended_set,
	},
};

static const struct user_regset_view view = {
	.name = "x86_64",
	.e_machine = EM_X86_64,
	.regsets = regsets,
	.n = ARRAY_SIZE(regsets),
};

/*
 * A debugger learns from the kernel how long the extended state is. The host knows, and the
 * length is the same for every thread, so the first thread that is looked at gives it.
 */
const struct user_regset_view *task_user_regset_view(struct task_struct *task)
{
	if (!READ_ONCE(regsets[EXTENDED].n)) {
		unsigned long length, area = extended_read(task, &length);

		if (area) {
			WRITE_ONCE(regsets[EXTENDED].n, length / WORD);
			free_pages(area, HOSTED_EXTENDED_ORDER);
		}
	}
	return &view;
}

#define REGISTER(name)	{ #name, offsetof(struct pt_regs, name) }
static const struct {
	const char *name;
	int offset;
} register_names[] = {
	REGISTER(r15), REGISTER(r14), REGISTER(r13), REGISTER(r12), REGISTER(bp), REGISTER(bx),
	REGISTER(r11), REGISTER(r10), REGISTER(r9), REGISTER(r8), REGISTER(ax), REGISTER(cx),
	REGISTER(dx), REGISTER(si), REGISTER(di), REGISTER(orig_ax), REGISTER(ip), REGISTER(cs),
	REGISTER(flags), REGISTER(sp), REGISTER(ss),
};

int regs_query_register_offset(const char *name)
{
	unsigned int at;

	for (at = 0; at < ARRAY_SIZE(register_names); at++)
		if (!strcmp(register_names[at].name, name))
			return register_names[at].offset;
	return -EINVAL;
}

/* The processor raises an exception after each instruction while the trap flag is set. */
void user_enable_single_step(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;

	hosted_regs_change(task);
	set_tsk_thread_flag(task, TIF_SINGLESTEP);
	if (!(thread->regs.flags & X86_EFLAGS_TF)) {
		thread->regs.flags |= X86_EFLAGS_TF;
		thread->stepped = true;
	}
}

void user_disable_single_step(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;

	clear_tsk_thread_flag(task, TIF_SINGLESTEP);
	if (thread->stepped) {
		hosted_regs_change(task);
		thread->regs.flags &= ~X86_EFLAGS_TF;
		thread->stepped = false;
	}
}

void ptrace_disable(struct task_struct *child)
{
	user_disable_single_step(child);
}

/*
 * A word of struct user, which starts with the registers. The rest describes the old core
 * files and reads as 0, the debug registers too: a guest process has none set.
 */
static bool user_word(unsigned long address)
{
	return IS_ALIGNED(address, WORD) && address < sizeof(struct user);
}

long arch_ptrace(struct task_struct *child, long request,
		 unsigned long address, unsigned long data)
{
	void __user *user = (void __user *)data;

	switch (request) {
	case PTRACE_PEEKUSR:
		if (!user_word(address))
			return -EIO;
		hosted_regs_whole(child);
		return put_user(address < sizeof(struct user_regs_struct) ?
				register_read(child, address) : 0,
				(unsigned long __user *)user);
	case PTRACE_POKEUSR:
		if (!user_word(address) || address >= sizeof(struct user_regs_struct))
			return -EIO;
		hosted_regs_whole(child);
		return register_write(child, address, data);
	case PTRACE_GETREGS:
		return copy_regset_to_user(child, &view, GENERAL, 0,
					   sizeof(struct user_regs_struct), user);
	case PTRACE_SETREGS:
		return copy_regset_from_user(child, &view, GENERAL, 0,
					     sizeof(struct user_regs_struct), user);
	case PTRACE_GETFPREGS:
		return copy_regset_to_user(child, &view, FLOATING_POINT, 0,
					   sizeof(struct user_i387_struct), user);
	case PTRACE_SETFPREGS:
		return copy_regset_from_user(child, &view, FLOATING_POINT, 0,
					     sizeof(struct user_i387_struct), user);
	case PTRACE_ARCH_PRCTL:
		/* arch_prctl of the child: its option is `data`, and its value is `address`. */
		switch (data) {
		case ARCH_SET_FS:
			return register_write(child, PLACE(fs_base), address) ? -EPERM : 0;
		case ARCH_SET_GS:
			return register_write(child, PLACE(gs_base), address) ? -EPERM : 0;
		case ARCH_GET_FS:
		case ARCH_GET_GS:
			hosted_regs_whole(child);
			return put_user(data == ARCH_GET_FS ? child->thread.fsbase :
					child->thread.gsbase, (unsigned long __user *)address);
		}
		return -EINVAL;
	}
	return ptrace_request(child, request, address, data);
}

/*
 * What a task that waits in the kernel is doing, for /proc/<pid>/syscall, also when no debugger
 * traces it. A system call's number, its arguments and the address after it come with the call,
 * but its stack pointer does not, nor does anything of a fault the task waits in: the host hands
 * over the call alone. So those are asked of the host's thread, into a copy, which costs nothing
 * until somebody asks. The task's own registers stay as they are, since it may run again
 * meanwhile, which the second look at it finds.
 */
int __real_task_current_syscall(struct task_struct *target, struct syscall_info *info);

int __wrap_task_current_syscall(struct task_struct *target, struct syscall_info *info)
{
	unsigned long registers[HOSTED_REGISTERS];
	struct pt_regs *regs = (struct pt_regs *)registers;
	unsigned long switches;
	unsigned int state;

	if (target == current) {
		hosted_regs_whole(current);
		return __real_task_current_syscall(target, info);
	}
	state = READ_ONCE(target->__state);
	if (unlikely(!state))
		return -EAGAIN;
	switches = wait_task_inactive(target, state);
	if (unlikely(!switches) || __real_task_current_syscall(target, info))
		return -EAGAIN;
	if (!target->thread.whole && target->thread.guest) {
		if (!hosted_host->guest_registers(target->thread.guest, registers))
			return -EAGAIN;
		info->sp = regs->sp;
		info->data.instruction_pointer = regs->ip;
	}
	if (unlikely(wait_task_inactive(target, state) != switches))
		return -EAGAIN;
	return 0;
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Breakpoints and watchpoints of a guest process's code, for perf's events and for debuggers.
 *
 * The processor that runs the code is the host's: the thread's compartment has the four debug
 * registers of x86-64, which the host sets for the thread (guest_debug). The kernel keeps what
 * each of its processors has installed, as an x86-64 kernel keeps its processors' registers:
 * perf installs the events of the task that runs, and those of the processor. Before a thread's
 * code runs, the host is told when that is not what the thread's host thread has, which is
 * nearly never: a thread with no breakpoint on its processor and none in its host thread looks
 * at two words.
 *
 * A breakpoint the code meets is a debug exception, with which ones in DR6's form. Each one's
 * event is told, and a debugger's breakpoint becomes the debugger's SIGTRAP.
 */

#include <linux/errno.h>
#include <linux/hw_breakpoint.h>
#include <linux/kdebug.h>
#include <linux/notifier.h>
#include <linux/percpu.h>
#include <linux/perf_event.h>
#include <linux/printk.h>
#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/hw_breakpoint.h>
#include <asm/processor-flags.h>

/* What a processor has installed: each breakpoint's event and address, and DR7. */
struct installed {
	struct perf_event *events[HBP_NUM];
	unsigned long words[HOSTED_DEBUG_WORDS];
};

#define CONTROL	HBP_NUM

static DEFINE_PER_CPU(struct installed, installed);

/* Breakpoint `slot`'s bits in DR7: its local switch, and its kind and length. */
static unsigned long control_of(int slot, const struct arch_hw_breakpoint *info)
{
	return (1UL << (slot * 2)) |
	       ((unsigned long)(info->kind | info->len << 2) << (16 + slot * 4));
}

int arch_install_hw_breakpoint(struct perf_event *bp)
{
	struct arch_hw_breakpoint *info = counter_arch_bp(bp);
	struct installed *here = this_cpu_ptr(&installed);
	int slot;

	for (slot = 0; slot < HBP_NUM; slot++) {
		if (!here->events[slot]) {
			here->events[slot] = bp;
			here->words[slot] = info->address;
			here->words[CONTROL] |= control_of(slot, info);
			return 0;
		}
	}
	/* The generic code counts the slots, and has no more events installed than there are. */
	WARN_ONCE(1, "hosted: no breakpoint is free\n");
	return -EBUSY;
}

void arch_uninstall_hw_breakpoint(struct perf_event *bp)
{
	struct installed *here = this_cpu_ptr(&installed);
	int slot;

	for (slot = 0; slot < HBP_NUM; slot++) {
		if (here->events[slot] == bp) {
			here->words[CONTROL] &= ~control_of(slot, counter_arch_bp(bp));
			here->words[slot] = 0;
			here->events[slot] = NULL;
			return;
		}
	}
}

bool hosted_debug_owed(struct task_struct *task)
{
	const unsigned long *now = this_cpu_ptr(&installed)->words;
	const unsigned long *given = task->thread.debug_given;

	BUILD_BUG_ON(sizeof(task->thread.debug_given) != sizeof(now[0]) * HOSTED_DEBUG_WORDS);
	if (!now[CONTROL] && !given[CONTROL])
		return false;
	return memcmp(now, given, sizeof(task->thread.debug_given)) != 0;
}

/*
 * Called with preemption on: the host waits for the thread. The processor may change meanwhile,
 * which the look before the run finds.
 */
void hosted_debug_give(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;
	unsigned long words[HOSTED_DEBUG_WORDS];

	preempt_disable();
	memcpy(words, this_cpu_ptr(&installed)->words, sizeof(words));
	preempt_enable();
	/*
	 * The host said that it gives breakpoints, and a debugger's were given when it set them
	 * (hosted_debug_try). What is refused here is an event of perf's that the host's kernel has
	 * no free breakpoint for now, which perf counts nothing for, as for one it could not place.
	 */
	if (!hosted_host->guest_debug(thread->guest, words))
		pr_warn_ratelimited("hosted: the host has no free breakpoint for a thread now\n");
	memcpy(thread->debug_given, words, sizeof(words));
}

int hosted_debug_try(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;
	unsigned long words[HOSTED_DEBUG_WORDS] = {};
	int slot;

	if (!hosted_host->passes || !thread->guest)
		return 0;
	for (slot = 0; slot < HBP_NUM; slot++) {
		struct perf_event *bp = thread->ptrace_bps[slot];

		if (!bp || bp->attr.disabled)
			continue;
		words[slot] = counter_arch_bp(bp)->address;
		words[CONTROL] |= control_of(slot, counter_arch_bp(bp));
	}
	if (!words[CONTROL] && !thread->debug_given[CONTROL])
		return 0;
	if (!hosted_host->guest_debug(thread->guest, words))
		return -ENOSPC;
	memcpy(thread->debug_given, words, sizeof(words));
	return 0;
}

/* Only addresses of a guest process: the kernel's own code is host code. */
int arch_check_bp_in_kernelspace(struct arch_hw_breakpoint *hw)
{
	unsigned long length = 1UL << (hw->len == HOSTED_BREAKPOINT_LEN_8 ? 3 : hw->len);

	return hw->address >= TASK_SIZE || TASK_SIZE - hw->address < length;
}

int hw_breakpoint_arch_parse(struct perf_event *bp, const struct perf_event_attr *attr,
			     struct arch_hw_breakpoint *hw)
{
	/* A host that gives a thread none is a processor whose breakpoints are all taken. */
	if (!hosted_host->breakpoints())
		return -ENOSPC;
	hw->address = attr->bp_addr;
	switch (attr->bp_type) {
	case HW_BREAKPOINT_X:
		/* An instruction's breakpoint is at its first byte, as perf's tools ask for it. */
		if (attr->bp_len != sizeof(long))
			return -EINVAL;
		hw->kind = HOSTED_BREAKPOINT_EXECUTE;
		hw->len = HOSTED_BREAKPOINT_LEN_1;
		break;
	case HW_BREAKPOINT_W:
		hw->kind = HOSTED_BREAKPOINT_WRITE;
		break;
	case HW_BREAKPOINT_W | HW_BREAKPOINT_R:
		hw->kind = HOSTED_BREAKPOINT_ACCESS;
		break;
	default:
		/* The processor has no breakpoint for reads alone. */
		return -EINVAL;
	}
	if (hw->kind != HOSTED_BREAKPOINT_EXECUTE) {
		switch (attr->bp_len) {
		case HW_BREAKPOINT_LEN_1:
			hw->len = HOSTED_BREAKPOINT_LEN_1;
			break;
		case HW_BREAKPOINT_LEN_2:
			hw->len = HOSTED_BREAKPOINT_LEN_2;
			break;
		case HW_BREAKPOINT_LEN_4:
			hw->len = HOSTED_BREAKPOINT_LEN_4;
			break;
		case HW_BREAKPOINT_LEN_8:
			hw->len = HOSTED_BREAKPOINT_LEN_8;
			break;
		default:
			return -EINVAL;
		}
		/* The processor watches an aligned range of that many bytes. */
		if (hw->address & (attr->bp_len - 1))
			return -EINVAL;
	}
	/* What the kernel runs is host code, which the guest's registers do not reach. */
	if (arch_check_bp_in_kernelspace(hw))
		return -EINVAL;
	return 0;
}

/*
 * Tells the event of each breakpoint the code met, and takes it out of `status`. A breakpoint
 * of an instruction stops the code before it runs, so the instruction runs once without it:
 * the resume flag.
 */
int hw_breakpoint_exceptions_notify(struct notifier_block *unused, unsigned long val,
				    void *data)
{
	struct die_args *args = data;
	unsigned long *status = (unsigned long *)args->err;
	struct installed *here;
	int slot;

	if (val != DIE_DEBUG)
		return NOTIFY_DONE;
	here = this_cpu_ptr(&installed);
	for (slot = 0; slot < HBP_NUM; slot++) {
		struct perf_event *bp = here->events[slot];

		if (!(*status & (1UL << slot)))
			continue;
		*status &= ~(1UL << slot);
		if (!bp)
			continue;
		if (counter_arch_bp(bp)->kind == HOSTED_BREAKPOINT_EXECUTE) {
			hosted_regs_change(current);
			args->regs->flags |= X86_EFLAGS_RF;
		}
		perf_bp_event(bp, args->regs);
	}
	return *status || current->thread.debug_status ? NOTIFY_DONE : NOTIFY_STOP;
}

void hw_breakpoint_pmu_read(struct perf_event *bp)
{
}

bool hosted_debug_exception(struct pt_regs *regs, unsigned long *status)
{
	current->thread.debug_status = 0;
	if (notify_die(DIE_DEBUG, "debug", regs, (long)status, 1, SIGTRAP) == NOTIFY_STOP)
		return false;
	*status |= current->thread.debug_status;
	return true;
}

/*
 * A debugger's breakpoint met: it is told as the debugger's DR6 says, and the exception becomes
 * SIGTRAP (kernel/guest_x86_64.c).
 */
void hosted_ptrace_triggered(struct perf_event *bp, struct perf_sample_data *data,
			     struct pt_regs *regs)
{
	struct thread_struct *thread = &current->thread;
	int slot;

	for (slot = 0; slot < HBP_NUM; slot++)
		if (thread->ptrace_bps[slot] == bp)
			thread->debug_status |= 1UL << slot;
}

/* A task that runs another program keeps no debugger's breakpoint. */
void flush_ptrace_hw_breakpoint(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;
	int slot;

	for (slot = 0; slot < HBP_NUM; slot++) {
		if (thread->ptrace_bps[slot]) {
			unregister_hw_breakpoint(thread->ptrace_bps[slot]);
			thread->ptrace_bps[slot] = NULL;
		}
	}
	thread->ptrace_dr7 = 0;
	thread->debug_status = 0;
}

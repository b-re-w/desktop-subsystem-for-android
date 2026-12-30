// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a program asks of the processor's guesses about its own code (PR_SET_SPECULATION_CTRL), as the
 * processor's Linux answers it.
 *
 * Whether loads wait for the stores before them is the state of an ARM64 thread (PSTATE.SSBS). An x86-64
 * processor has a control for it, which the host turns on for the processors of a program's compartment: for
 * all of the program's threads then, and until the program is another one, which is more than was asked for.
 *
 * What other programs do to the processor's guess of where code branches to is kept from every program always,
 * since each has a compartment of its own. A host without compartments answers for its own kernel there, and
 * this one says nothing.
 */

#include <linux/nospec.h>
#include <linux/prctl.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>

#include <asm/door.h>
#include <asm/guards.h>
#include <asm/host.h>
#include <asm/processor.h>

#ifdef CONFIG_HOSTED_ARM64
#include <asm/hwcap.h>
#include <asm/elf.h>

#define SSBS	(1UL << 12)

static bool can_wait(void)
{
	return hosted_elf_hwcap & HWCAP_SSBS;
}

static int have_wait(struct task_struct *task, bool waits)
{
	struct pt_regs *regs = task_pt_regs(task);

	/* Its registers are the kernel's now, and the host gives the thread what is here. */
	hosted_regs_whole(task);
	if (waits)
		regs->pstate &= ~SSBS;
	else
		regs->pstate |= SSBS;
	task->thread.changed = true;
	return 0;
}

void hosted_guards_run(void)
{
}

#else

static bool can_wait(void)
{
	return hosted_host->space_guard(0);
}

void hosted_guards_run(void)
{
	struct mm_struct *mm = current->mm;

	if (likely(!task_spec_ssb_disable(current)) || !mm || mm->context.guarded)
		return;
	mm->context.guarded = hosted_host->space_guard(mm->context.space);
}

static int have_wait(struct task_struct *task, bool waits)
{
	/* It is before the thread runs on, which it does by the host from here. */
	return 0;
}

#endif

static int store_bypass_set(struct task_struct *task, unsigned long how)
{
	/* The host is asked, and has the thread run on. */
	hosted_go_outside();
	if (!can_wait())
		return -ENXIO;
	switch (how) {
	case PR_SPEC_ENABLE:
		if (task_spec_ssb_force_disable(task))
			return -EPERM;
		task_clear_spec_ssb_disable(task);
		task_clear_spec_ssb_noexec(task);
		return have_wait(task, false);
	case PR_SPEC_DISABLE:
		task_set_spec_ssb_disable(task);
		task_clear_spec_ssb_noexec(task);
		return have_wait(task, true);
	case PR_SPEC_FORCE_DISABLE:
		task_set_spec_ssb_disable(task);
		task_set_spec_ssb_force_disable(task);
		task_clear_spec_ssb_noexec(task);
		return have_wait(task, true);
	case PR_SPEC_DISABLE_NOEXEC:
		if (task_spec_ssb_force_disable(task))
			return -EPERM;
		task_set_spec_ssb_disable(task);
		task_set_spec_ssb_noexec(task);
		return have_wait(task, true);
	}
	return -ERANGE;
}

static int store_bypass_get(struct task_struct *task)
{
	hosted_go_outside();
	if (!can_wait())
		return PR_SPEC_ENABLE;
	if (task_spec_ssb_force_disable(task))
		return PR_SPEC_PRCTL | PR_SPEC_FORCE_DISABLE;
	if (task_spec_ssb_noexec(task))
		return PR_SPEC_PRCTL | PR_SPEC_DISABLE_NOEXEC;
	if (task_spec_ssb_disable(task))
		return PR_SPEC_PRCTL | PR_SPEC_DISABLE;
	return PR_SPEC_PRCTL | PR_SPEC_ENABLE;
}

int arch_prctl_spec_ctrl_set(struct task_struct *task, unsigned long which, unsigned long how)
{
	switch (which) {
	case PR_SPEC_STORE_BYPASS:
		return store_bypass_set(task, how);
	case PR_SPEC_INDIRECT_BRANCH:
		if (!hosted_host->inside)
			break;
		switch (how) {
		case PR_SPEC_DISABLE:
		case PR_SPEC_FORCE_DISABLE:
			return 0;
		case PR_SPEC_ENABLE:
			return -EPERM;
		}
		return -ERANGE;
	}
	return -ENODEV;
}

int arch_prctl_spec_ctrl_get(struct task_struct *task, unsigned long which)
{
	switch (which) {
	case PR_SPEC_STORE_BYPASS:
		return store_bypass_get(task);
	case PR_SPEC_INDIRECT_BRANCH:
		if (!hosted_host->inside)
			break;
		return PR_SPEC_DISABLE;
	}
	return -ENODEV;
}

void hosted_guards_exec(struct task_struct *task)
{
	if (!task_spec_ssb_noexec(task))
		return;
	task_clear_spec_ssb_disable(task);
	task_clear_spec_ssb_noexec(task);
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * How a guest process that was killed ends where its threads run on the host by themselves. A thread
 * may not heed that its task wants it back, and a task that went on without it would hand over its
 * futexes, or tell its parent of its end, while the program still writes. So the host stops the whole
 * process (space_stop), which it cannot refuse, once none of the tasks in its address space lives.
 */

#include <linux/atomic.h>
#include <linux/lockdep.h>
#include <linux/mm.h>
#include <linux/rcupdate.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>

#include <asm/ending.h>
#include <asm/host.h>
#include <asm/processor.h>

void hosted_lives(struct task_struct *task, struct mm_struct *mm)
{
	task->thread.lives = 1;
	atomic_inc(&mm->context.lives);
}

/* Whether `task` was the last in `mm` that lived, and somebody waits for the process to stop. */
static bool last_of(struct task_struct *task, struct mm_struct *mm)
{
	/* Whoever ends the group counts its tasks out, and each does so itself as it leaves. */
	if (!xchg(&task->thread.lives, 0))
		return false;
	return atomic_dec_and_test(&mm->context.lives) && READ_ONCE(mm->context.stops);
}

void hosted_lives_no_more(struct task_struct *task, struct mm_struct *mm)
{
	if (last_of(task, mm))
		hosted_host->space_stop(mm->context.space);
}

bool hosted_group_ends(void)
{
	struct mm_struct *mm = current->mm;
	struct task_struct *task;
	bool last = false;

	WRITE_ONCE(mm->context.stops, true);
	rcu_read_lock();
	for_each_thread(current, task)
		last |= last_of(task, mm);
	rcu_read_unlock();
	if (last)
		hosted_host->space_stop(mm->context.space);
	return !atomic_read(&mm->context.lives);
}

bool hosted_group_is_over(void)
{
	struct signal_struct *signal = current->signal;

	lockdep_assert_held(&current->sighand->siglock);
	/* Another thread runs a new program, and lives on. */
	if (!(signal->flags & SIGNAL_GROUP_EXIT))
		return false;
	/*
	 * A dump has the registers of all the group's threads. It is made with the signal that caused it as
	 * the group's end, and a kill puts its own there. Without a dump there is no core_state: this kernel
	 * writes none (CONFIG_ELF_CORE).
	 */
	return !signal->core_state || signal->group_exit_code == SIGKILL;
}

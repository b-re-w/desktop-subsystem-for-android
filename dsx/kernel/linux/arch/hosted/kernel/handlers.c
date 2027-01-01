// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The kernel's own threads have one record together of what signals do.
 *
 * Every process has such a record of 2 KiB, with what each of the 64 signals does. Linux gives one to each
 * thread of the kernel's too, a copy of what the thread that starts them has: all signals are ignored.
 * With 22 processors there are some 200 of those threads. So all share that thread's, and one that wants
 * a signal gets a record of its own before it says so.
 */

#include <linux/kthread.h>
#include <linux/refcount.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/signal.h>
#include <linux/slab.h>

pid_t __real_kernel_thread(int (*run)(void *), void *with, const char *name, unsigned long flags);
pid_t __wrap_kernel_thread(int (*run)(void *), void *with, const char *name, unsigned long flags);
void __real_kernel_sigaction(int signal, __sighandler_t action);
void __wrap_kernel_sigaction(int signal, __sighandler_t action);

pid_t __wrap_kernel_thread(int (*run)(void *), void *with, const char *name, unsigned long flags)
{
	/* The thread that starts the others is itself started by one whose record is the first program's. */
	if (current == kthreadd_task)
		flags |= CLONE_SIGHAND;
	return __real_kernel_thread(run, with, name, flags);
}

void __wrap_kernel_sigaction(int signal, __sighandler_t action)
{
	struct sighand_struct *shared = current->sighand, *own;

	if ((current->flags & PF_KTHREAD) && refcount_read(&shared->count) != 1) {
		/* The caller is told of no failure, and it is little. */
		own = kmem_cache_alloc(sighand_cachep, GFP_KERNEL | __GFP_NOFAIL);
		refcount_set(&own->count, 1);
		write_lock_irq(&tasklist_lock);
		spin_lock(&shared->siglock);
		memcpy(own->action, shared->action, sizeof(own->action));
		rcu_assign_pointer(current->sighand, own);
		spin_unlock(&shared->siglock);
		write_unlock_irq(&tasklist_lock);
		__cleanup_sighand(shared);
	}
	__real_kernel_sigaction(signal, action);
}

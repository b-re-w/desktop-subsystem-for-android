// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_threads_of_the_kernel_share_what_signals_do
 *
 * Two of the kernel's threads have one record of what signals do. One says that it wants a signal, and then
 * has a record of its own: the signal comes to it, and the other one still ignores the same signal.
 */

#include <linux/completion.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/kthread.h>
#include <linux/printk.h>
#include <linux/sched/signal.h>
#include <linux/signal.h>

static DECLARE_COMPLETION(handlers_ready);

/* kthread_stop() marks the thread as notified, which signal_pending() takes for a signal. No signal came by that. */
static bool handlers_heard(void)
{
	if (!task_sigpending(current))
		return false;
	flush_signals(current);
	return true;
}

static int handlers_wait(void *wants)
{
	bool heard = false;

	if (wants)
		allow_signal(SIGUSR1);
	complete(&handlers_ready);
	while (!kthread_should_stop()) {
		set_current_state(TASK_INTERRUPTIBLE);
		heard |= handlers_heard();
		if (!kthread_should_stop())
			schedule();
		__set_current_state(TASK_RUNNING);
	}
	return handlers_heard() || heard;
}

static int __init handlers_test(void)
{
	struct task_struct *plain = kthread_create(handlers_wait, NULL, "hosted_plain");
	struct task_struct *wants = kthread_create(handlers_wait, (void *)1, "hosted_wants");
	bool shared, own, heard = false, ignored = false;

	if (IS_ERR(plain) || IS_ERR(wants)) {
		pr_info("hosted_handlers: FAILED: no thread could be made\n");
		return 0;
	}
	shared = plain->sighand == wants->sighand && plain->sighand == kthreadd_task->sighand;
	wake_up_process(plain);
	wake_up_process(wants);
	wait_for_completion(&handlers_ready);
	wait_for_completion(&handlers_ready);
	own = plain->sighand == kthreadd_task->sighand && wants->sighand != plain->sighand &&
	      plain->sighand->action[SIGUSR1 - 1].sa.sa_handler == SIG_IGN;
	send_sig(SIGUSR1, plain, 1);
	send_sig(SIGUSR1, wants, 1);
	ignored = !kthread_stop(plain);
	heard = kthread_stop(wants) == 1;
	pr_info("hosted_handlers: %s: two threads have %s record, the one that wants a signal has %s and %s it, and the other %s it\n",
		shared && own && heard && ignored ? "PASSED" : "FAILED", shared ? "one" : "more than one",
		own ? "its own" : "none of its own", heard ? "gets" : "does not get",
		ignored ? "ignores" : "gets");
	return 0;
}
late_initcall(handlers_test);

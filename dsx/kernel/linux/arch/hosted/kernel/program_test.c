// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * fr37_a_process_goes_by_the_name_its_maker_gave
 *
 * What a process says of its next child holds for that one, and for what the child makes and runs.
 *
 * nfr1_only_who_may_name_a_process_does
 *
 * Root says it, and whom root let. No other process does, not even a child of one that may, so a
 * process shows itself under no name but its own.
 */

#include <linux/completion.h>
#include <linux/cred.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uidgid.h>

#include <asm/program.h>

#include "program.h"

/* Android's number for an app, which is as good as any but root's. */
#define SOMEBODY	10123

static bool __init goes_by(const struct mm_struct *mm, const char *text)
{
	const struct hosted_program_name *name = mm->context.name;

	if (!text)
		return !name;
	return name && name->length == strlen(text) && !memcmp(name->text, text, name->length);
}

/* `mm` becomes that of a process the running one makes by fork, or of its own new program. */
static void __init make(struct mm_struct *mm, bool fork)
{
	hosted_program_end(mm);
	hosted_program_begin(fork ? &init_task : current, mm);
}

/* Says `text` as SOMEBODY. */
static int __init somebody_says(const char *text)
{
	const struct cred *before;
	struct cred *cred = prepare_creds();
	int err;

	if (!cred)
		return -ENOMEM;
	cred->fsuid = make_kuid(&init_user_ns, SOMEBODY);
	before = override_creds(cred);
	err = hosted_program_say(text);
	put_cred(revert_creds(before));
	return err;
}

static const char *__init children(struct mm_struct *child, struct mm_struct *other)
{
	static const char *const refused[] = { "", "name", "name ", "name a\nb", "names a", "nobody" };
	unsigned int at;

	make(child, true);
	if (!goes_by(child, NULL))
		return "a process that nobody named goes by a name";
	if (hosted_program_say("name org.example.one"))
		return "root could not name a process";
	make(child, true);
	make(other, true);
	if (!goes_by(child, "org.example.one"))
		return "a process does not go by the name it was given";
	if (!goes_by(other, NULL))
		return "a name held for a second process";
	if (hosted_program_say("name org.example.one") || hosted_program_say("none"))
		return "root could not take a name back";
	make(child, true);
	if (!goes_by(child, NULL))
		return "a name that was taken back held";
	for (at = 0; at < ARRAY_SIZE(refused); at++)
		if (hosted_program_say(refused[at]) != -EINVAL)
			return "something that says nothing was taken";
	if (somebody_says("name org.example.two") != -EPERM)
		return "a process named another without leave";
	return NULL;
}

/* The running process is one that root made, and named or let name others. */
static const char *__init of_a_child(bool may, struct mm_struct *child)
{
	if (!may) {
		make(child, true);
		if (!goes_by(child, "org.example.app"))
			return "what a process makes does not go by its name";
		make(child, false);
		if (!goes_by(child, "org.example.app"))
			return "a process lost its name with a new program";
		if (somebody_says("name org.example.other") != -EPERM)
			return "a process that was named named another";
		return NULL;
	}
	if (somebody_says("name org.example.client"))
		return "whom root let name processes could not";
	make(child, true);
	if (!goes_by(child, "org.example.client"))
		return "the name such a process gave does not hold";
	if (child->context.names)
		return "the leave to name processes went on to a child";
	make(child, false);
	if (child->context.names)
		return "the leave to name processes went on to a new program";
	return NULL;
}

static const char *__init with_spaces(struct mm_struct *maker, struct mm_struct *made,
				      struct mm_struct *child, struct mm_struct *other)
{
	const char *wrong;
	int may;

	kthread_use_mm(maker);
	wrong = children(child, other);
	kthread_unuse_mm(maker);
	for (may = 0; !wrong && may < 2; may++) {
		kthread_use_mm(maker);
		if (hosted_program_say(may ? "names" : "name org.example.app"))
			wrong = "root could not say it";
		make(made, true);
		kthread_unuse_mm(maker);
		if (wrong)
			break;
		kthread_use_mm(made);
		wrong = of_a_child(may, child);
		kthread_unuse_mm(made);
	}
	return wrong;
}

static DECLARE_COMPLETION(done);

static int __init program_run(void *unused)
{
	struct mm_struct *all[4];
	const char *wrong = NULL;
	int at;

	for (at = 0; at < ARRAY_SIZE(all); at++) {
		all[at] = mm_alloc();
		if (!all[at])
			wrong = "no memory";
	}
	if (!wrong)
		wrong = with_spaces(all[0], all[1], all[2], all[3]);
	for (at = 0; at < ARRAY_SIZE(all); at++)
		if (all[at])
			mmput(all[at]);
	pr_info("hosted_program: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "each process goes by the name its maker gave, and only who may gives one");
	complete(&done);
	return 0;
}

static int __init program_test(void)
{
	struct task_struct *task = kthread_run(program_run, NULL, "hosted_program");

	if (IS_ERR(task)) {
		pr_info("hosted_program: FAILED: no thread for it\n");
		return 0;
	}
	/* What it runs goes once the kernel has started. */
	wait_for_completion(&done);
	return 0;
}
late_initcall_sync(program_test);

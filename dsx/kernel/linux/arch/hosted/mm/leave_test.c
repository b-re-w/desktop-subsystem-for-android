// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * x_fr23_a_process_is_the_next_childs_only_of_the_same_user_and_rights
 *
 * The host's process of a child that ended is for a next child that is what that one was: the same
 * users, groups, capabilities, namespaces and filters of system calls. When its maker makes one that
 * differs in any of them the host is told, before it hears of that child, to let go of the process.
 */

#include <linux/cred.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/uidgid.h>

#include <asm/host.h>
#include <asm/leave.h>
#include <asm/mmu_context.h>

/* The host's calls, with what lets go of a process watched. It stays: another processor may read it. */
static struct hosted_host watching;
static const struct hosted_host *real;
static unsigned long watched;
static atomic_t times = ATOMIC_INIT(0);

static void watch_waits(unsigned long maker)
{
	if (maker == READ_ONCE(watched))
		atomic_inc(&times);
	else
		real->space_waits(maker);
}

/* Each way in which another child may differ, by its number. False when there is none by that number. */
static bool __init differs(struct hosted_leave *is, struct cred *cred, int way)
{
	switch (way) {
	case 0:
		cred->uid = KUIDT_INIT(10001);
		return true;
	case 1:
		cred->euid = KUIDT_INIT(10001);
		return true;
	case 2:
		cred->fsgid = KGIDT_INIT(10001);
		return true;
	case 3:
		cap_lower(cred->cap_permitted, CAP_SYS_ADMIN);
		return true;
	case 4:
		cap_lower(cred->cap_bset, CAP_SYS_ADMIN);
		return true;
	case 5:
		cred->securebits ^= 1;
		return true;
	case 6:
		is->filters++;
		return true;
	case 7:
		is->mode++;
		return true;
	case 8:
		is->no_new_privs = !is->no_new_privs;
		return true;
	case 9:
		is->namespaces[2]++;
		return true;
	case 10: {
		struct group_info *groups = groups_alloc(cred->group_info->ngroups + 1);

		if (!groups)
			return false;
		for (int at = 0; at < groups->ngroups; at++)
			groups->gid[at] = KGIDT_INIT(3003 + at);
		put_group_info(cred->group_info);
		cred->group_info = groups;
		return true;
	}
	default:
		return false;
	}
}

/* A child of `maker` that is like this task ends, and its process is kept. */
static bool __init keeps(struct mm_struct *maker)
{
	struct hosted_leave *is = kmalloc(sizeof(*is), GFP_KERNEL);

	if (!is || !hosted_leave_take(current, current, is)) {
		kfree(is);
		return false;
	}
	hosted_leave_like(maker, is, true);
	return maker->context.kept;
}

static const char *__init leave_run(struct mm_struct *maker)
{
	struct hosted_leave next;
	struct cred *cred;
	int way;

	for (way = 0;; way++) {
		bool other;

		atomic_set(&times, 0);
		if (!keeps(maker) || !keeps(maker))
			return "no memory";
		hosted_leave_next(current, maker);
		if (atomic_read(&times) || !maker->context.kept)
			return "the process went although the next child was like the last";
		if (!hosted_leave_take(current, current, &next))
			return "this task has no namespaces";
		cred = prepare_creds();
		if (!cred) {
			hosted_leave_drop(&next);
			return "no memory";
		}
		hosted_leave_drop(&next);
		next.cred = cred;
		other = differs(&next, cred, way);
		hosted_leave_like(maker, &next, false);
		hosted_leave_drop(&next);
		if (!other)
			break;
		if (atomic_read(&times) != 1 || maker->context.kept) {
			pr_info("hosted_leave: the difference is number %d\n", way);
			return "the process was still there for a child that may do something else";
		}
	}
	/* The last one was a copy in which nothing differs. */
	if (way < 11 || atomic_read(&times))
		return "a child whose rights are a copy of the last one's did not count as like it";
	return NULL;
}

static int __init leave_test(void)
{
	struct mm_struct *maker = mm_alloc();
	const char *wrong = "no address space";

	real = hosted_host;
	watching = *real;
	watching.space_waits = watch_waits;
	if (maker && maker->context.space) {
		WRITE_ONCE(watched, maker->context.space);
		WRITE_ONCE(hosted_host, &watching);
		wrong = leave_run(maker);
		WRITE_ONCE(hosted_host, real);
	}
	if (maker)
		mmput(maker);
	pr_info("hosted_leave: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "a process was the next child's only of the same user and rights");
	return 0;
}
late_initcall_sync(leave_test);

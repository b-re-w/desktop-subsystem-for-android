/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_LEAVE_H
#define _ASM_HOSTED_LEAVE_H

#include <linux/types.h>

struct cred;
struct mm_struct;
struct task_struct;

/* What a process may do and sees: two that are alike in it may have one host process in turn (mm/leave.c). */
struct hosted_leave {
	const struct cred *cred;
	u64 namespaces[8];
	int filters, mode;
	bool no_new_privs;
};

bool hosted_leave_take(struct task_struct *task, struct task_struct *like, struct hosted_leave *is);
void hosted_leave_drop(struct hosted_leave *is);
bool hosted_leave_same(const struct hosted_leave *one, const struct hosted_leave *other);
void hosted_leave_like(struct mm_struct *maker, struct hosted_leave *now, bool keep);

void hosted_leave_begin(struct task_struct *task, struct mm_struct *mm);
void hosted_leave_next(struct task_struct *task, struct mm_struct *maker);
void hosted_leave_look(struct mm_struct *mm);
void hosted_leave_over(struct mm_struct *mm);
void hosted_leave_end(struct mm_struct *mm);

#endif

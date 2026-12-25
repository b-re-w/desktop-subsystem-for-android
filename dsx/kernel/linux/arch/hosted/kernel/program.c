// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Which program of the host's a process runs from. The host has one program for every process of
 * the guest, and may have others for those a user knows by a name of their own. Whoever makes such a
 * process says the name before, in /sys/kernel/security/dsx_program/child, and the host is told it
 * as it is asked for the process (space_program()). What a name means is the host's alone.
 *
 * Each write is one of these, and is about the next process that the writer makes by fork:
 *
 *   name <text>   the process goes by <text>, and so do those it makes, whatever they run
 *   names         the process may write this file too, about its own children
 *   none          neither
 *
 * A write takes the place of the one before, and the fork uses it up. A process that nobody said
 * anything of goes by its maker's name.
 *
 * A name can show a process as something it is not, so root alone writes the file, and those it let
 * do so with `names`, whose children may not. SELinux keeps the file's label to the programs that
 * are to.
 */

#include <linux/cred.h>
#include <linux/err.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/mm_types.h>
#include <linux/mutex.h>
#include <linux/refcount.h>
#include <linux/sched.h>
#include <linux/security.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include <linux/uidgid.h>
#include <linux/wait.h>

#include <asm/host.h>
#include <asm/program.h>

#include "program.h"

/* Held to change what a process says of its children: its threads share it. */
static DEFINE_MUTEX(saying);

static struct hosted_program_name *name_get(struct hosted_program_name *name)
{
	if (name)
		refcount_inc(&name->users);
	return name;
}

static void name_put(struct hosted_program_name *name)
{
	if (name && refcount_dec_and_test(&name->users))
		kfree(name);
}

void hosted_program_begin(struct task_struct *task, struct mm_struct *mm)
{
	struct mm_struct *maker = current->mm;

	/* It is a copy of its maker's until here, or zero. */
	mm->context.name = NULL;
	mm->context.child_name = NULL;
	mm->context.names = false;
	mm->context.child_names = false;
	mm->context.child_said = false;
	if (!maker || maker == mm)
		return;
	/* A new program of the process itself. */
	if (task == current) {
		mm->context.name = name_get(maker->context.name);
		return;
	}
	mutex_lock(&saying);
	if (maker->context.child_said) {
		mm->context.name = maker->context.child_name;
		mm->context.names = maker->context.child_names;
		maker->context.child_name = NULL;
		maker->context.child_names = false;
		maker->context.child_said = false;
	} else {
		mm->context.name = name_get(maker->context.name);
	}
	mutex_unlock(&saying);
}

void hosted_program_end(struct mm_struct *mm)
{
	name_put(mm->context.name);
	name_put(mm->context.child_name);
	mm->context.name = NULL;
	mm->context.child_name = NULL;
}

const char *hosted_program_name(const struct mm_struct *mm, unsigned long *length)
{
	const struct hosted_program_name *name = mm->context.name;

	*length = name ? name->length : 0;
	return name ? name->text : "";
}

/* Those whose host process waits for the host to know which program it is of. */
static DECLARE_WAIT_QUEUE_HEAD(asked);

void hosted_program_interrupt(void)
{
	wake_up_all(&asked);
}

void hosted_program_tell(struct mm_struct *mm)
{
	const struct hosted_program_name *name = mm->context.name;

	/* One that is killed meanwhile needs no program of its own any more. */
	if (name)
		wait_event_killable(asked, !hosted_host->space_program(mm->context.space,
								       name->text, name->length));
}

int hosted_program_say(const char *text)
{
	struct mm_struct *mm = current->mm;
	struct hosted_program_name *name = NULL, *before;
	bool names = false;
	size_t at;

	if (!mm)
		return -EINVAL;
	if (!uid_eq(current_fsuid(), GLOBAL_ROOT_UID) && !mm->context.names)
		return -EPERM;

	if (str_has_prefix(text, "name ")) {
		const char *word = text + strlen("name ");

		for (at = 0; word[at]; at++)
			if ((unsigned char)word[at] < ' ' || word[at] == 0x7f)
				return -EINVAL;
		if (!at || at > HOSTED_NAME_LONGEST)
			return -EINVAL;
		name = kmalloc(struct_size(name, text, at), GFP_KERNEL);
		if (!name)
			return -ENOMEM;
		refcount_set(&name->users, 1);
		name->length = at;
		memcpy(name->text, word, at);
	} else if (!strcmp(text, "names")) {
		names = true;
	} else if (strcmp(text, "none")) {
		return -EINVAL;
	}

	mutex_lock(&saying);
	before = mm->context.child_name;
	mm->context.child_name = name;
	mm->context.child_names = names;
	mm->context.child_said = true;
	mutex_unlock(&saying);
	name_put(before);
	return 0;
}

static ssize_t child_write(struct file *file, const char __user *from, size_t count,
			   loff_t *position)
{
	char text[HOSTED_NAME_LONGEST + 8];
	int err;

	if (!count || count >= sizeof(text))
		return -EINVAL;
	if (copy_from_user(text, from, count))
		return -EFAULT;
	text[count - (text[count - 1] == '\n')] = 0;
	err = hosted_program_say(text);
	return err ? err : count;
}

static const struct file_operations child_operations = {
	.write = child_write,
	.llseek = noop_llseek,
};

static int __init program_file(void)
{
	struct dentry *folder, *child;

	folder = securityfs_create_dir("dsx_program", NULL);
	if (IS_ERR(folder))
		return PTR_ERR(folder);
	/* Whom root let write it runs as another user. What it may do is asked at each write. */
	child = securityfs_create_file("child", 0222, folder, NULL, &child_operations);
	return PTR_ERR_OR_ZERO(child);
}
fs_initcall(program_file);

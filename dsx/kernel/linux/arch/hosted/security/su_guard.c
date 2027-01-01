// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The su guard: the guest's su exists only for the programs of the users the host allowed. For
 * any other, a stat, an access, an open or an exec of it says ENOENT, so su is a file that is
 * not there.
 *
 * The guest's control daemon and its init drive it through one file of securityfs,
 * /sys/kernel/security/dsa_su/control, with a command in each line:
 *
 *   path <absolute path>   watch the file at <absolute path> (a su)
 *   allow <uid>            let this user's programs see the watched files
 *   enable                 let the allowed users see the watched files
 *   disable                hide the watched files from every user
 *   reset                  forget every watched file and allowed user, and be disabled
 *
 * A watched file is always hidden from a user that is not allowed, and while the guard is
 * disabled from every user: turning it off never shows su to all.
 *
 * One write is one change. Its commands go into a new state, which takes the place of the one
 * there is only when every command was good, so a reset followed by the files and users of
 * another setting shows su to nobody in between. A path where nothing is is skipped: a guest has
 * its su at one of the paths, not at all of them. Any other command that is refused fails the
 * whole write and leaves the state as it was.
 *
 * Only root writes the file, and SELinux keeps its label to the programs that are to.
 *
 * The hooks run for every file a program names, so they take no lock: they read the state under
 * RCU, and a change is a new one.
 */

#define pr_fmt(fmt) "dsa_su: " fmt

#include <linux/binfmts.h>
#include <linux/cred.h>
#include <linux/err.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/lsm_hooks.h>
#include <linux/mutex.h>
#include <linux/namei.h>
#include <linux/path.h>
#include <linux/rcupdate.h>
#include <linux/security.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include <linux/uidgid.h>

#include "su_guard.h"

/* What lsm_list_modules() calls it: far above the numbers Linux gives its own modules. */
#define SU_GUARD_ID 900

#define MAX_FILES 8
#define MAX_USERS 256

struct watched {
	dev_t dev;
	unsigned long ino;
};

struct state {
	struct rcu_head rcu;
	bool enabled;
	unsigned int file_count;
	unsigned int user_count;
	struct watched files[MAX_FILES];
	kuid_t users[MAX_USERS];
};

/* NULL until the first write: then nothing is watched. */
static struct state __rcu *now;
/* Held by who changes it. */
static DEFINE_MUTEX(changing);

static bool watches(const struct state *state, const struct inode *inode)
{
	unsigned int i;

	for (i = 0; i < state->file_count; i++)
		if (state->files[i].ino == inode->i_ino &&
		    state->files[i].dev == inode->i_sb->s_dev)
			return true;
	return false;
}

static bool allows(const struct state *state, kuid_t user)
{
	unsigned int i;

	if (!state->enabled)
		return false;
	for (i = 0; i < state->user_count; i++)
		if (uid_eq(state->users[i], user))
			return true;
	return false;
}

/* ENOENT for a watched file the running program's user may not see. */
static int check(const struct inode *inode)
{
	const struct state *state;
	int answer = 0;

	if (!inode)
		return 0;
	rcu_read_lock();
	state = rcu_dereference(now);
	if (state && watches(state, inode) && !allows(state, current_fsuid()))
		answer = -ENOENT;
	rcu_read_unlock();
	return answer;
}

static int su_guard_inode_permission(struct inode *inode, int mask)
{
	return check(inode);
}

static int su_guard_inode_getattr(const struct path *path)
{
	return check(d_backing_inode(path->dentry));
}

static int su_guard_file_open(struct file *file)
{
	return check(file_inode(file));
}

static int su_guard_bprm_creds_for_exec(struct linux_binprm *bprm)
{
	return bprm->file ? check(file_inode(bprm->file)) : 0;
}

static struct security_hook_list hooks[] __ro_after_init = {
	LSM_HOOK_INIT(inode_permission, su_guard_inode_permission),
	LSM_HOOK_INIT(inode_getattr, su_guard_inode_getattr),
	LSM_HOOK_INIT(file_open, su_guard_file_open),
	LSM_HOOK_INIT(bprm_creds_for_exec, su_guard_bprm_creds_for_exec),
};

/* Watches the file at name, when there is one. */
static int watch(struct state *next, const char *name)
{
	struct inode *inode;
	struct path path;
	int err;

	err = kern_path(name, LOOKUP_FOLLOW, &path);
	if (err == -ENOENT || err == -ENOTDIR)
		return 0;
	if (err)
		return err;
	inode = d_backing_inode(path.dentry);
	if (!watches(next, inode)) {
		if (next->file_count < MAX_FILES)
			next->files[next->file_count++] = (struct watched){
				.dev = inode->i_sb->s_dev,
				.ino = inode->i_ino,
			};
		else
			err = -ENOSPC;
	}
	path_put(&path);
	return err;
}

static int allow(struct state *next, const char *digits)
{
	unsigned int value;
	kuid_t user;
	int err;

	err = kstrtouint(digits, 10, &value);
	if (err)
		return err;
	user = make_kuid(current_user_ns(), value);
	if (!uid_valid(user))
		return -EINVAL;
	if (next->user_count >= MAX_USERS)
		return -ENOSPC;
	next->users[next->user_count++] = user;
	return 0;
}

static int obey(struct state *next, char *line)
{
	char *argument = line;
	char *command = strsep(&argument, " ");

	argument = argument ? strim(argument) : "";
	if (!strcmp(command, "path") && *argument)
		return watch(next, argument);
	if (!strcmp(command, "allow") && *argument)
		return allow(next, argument);
	if (!strcmp(command, "enable")) {
		next->enabled = true;
		return 0;
	}
	if (!strcmp(command, "disable")) {
		next->enabled = false;
		return 0;
	}
	if (!strcmp(command, "reset")) {
		next->enabled = false;
		next->file_count = 0;
		next->user_count = 0;
		return 0;
	}
	return -EINVAL;
}

int su_guard_obey(char *text)
{
	struct state *next, *before;
	char *line, *rest = text;
	int err = 0;

	next = kzalloc(sizeof(*next), GFP_KERNEL);
	if (!next)
		return -ENOMEM;

	mutex_lock(&changing);
	before = rcu_dereference_protected(now, lockdep_is_held(&changing));
	if (before) {
		next->enabled = before->enabled;
		next->file_count = before->file_count;
		next->user_count = before->user_count;
		memcpy(next->files, before->files, sizeof(next->files));
		memcpy(next->users, before->users, sizeof(next->users));
	}
	while (!err && (line = strsep(&rest, "\n")))
		if (*line)
			err = obey(next, line);
	if (!err) {
		/* init says nothing when the file it writes is not there. */
		if (next->enabled)
			pr_info_once("su is hidden\n");
		rcu_assign_pointer(now, next);
	}
	mutex_unlock(&changing);

	if (err)
		kfree(next);
	else if (before)
		kfree_rcu(before, rcu);
	return err;
}

static ssize_t control_write(struct file *file, const char __user *from, size_t count,
			     loff_t *position)
{
	char *text;
	int err;

	if (!uid_eq(current_fsuid(), GLOBAL_ROOT_UID))
		return -EPERM;
	if (!count || count > PAGE_SIZE)
		return -EINVAL;
	text = memdup_user_nul(from, count);
	if (IS_ERR(text))
		return PTR_ERR(text);
	err = su_guard_obey(text);
	kfree(text);
	return err ? err : count;
}

static const struct file_operations control_operations = {
	.write = control_write,
	.llseek = noop_llseek,
};

static int __init su_guard_file(void)
{
	struct dentry *folder, *control;

	folder = securityfs_create_dir("dsa_su", NULL);
	if (IS_ERR(folder))
		return PTR_ERR(folder);
	control = securityfs_create_file("control", 0200, folder, NULL, &control_operations);
	return PTR_ERR_OR_ZERO(control);
}
fs_initcall(su_guard_file);

static const struct lsm_id id = {
	.name = "dsa_su",
	.id = SU_GUARD_ID,
};

static int __init su_guard_start(void)
{
	security_add_hooks(hooks, ARRAY_SIZE(hooks), &id);
	pr_info("su guard ready\n");
	return 0;
}

DEFINE_LSM(dsa_su) = {
	.name = "dsa_su",
	.init = su_guard_start,
};

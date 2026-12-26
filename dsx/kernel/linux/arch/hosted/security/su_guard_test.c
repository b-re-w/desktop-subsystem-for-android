// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The su guard in a running kernel: a file stands in for su, and an app's user looks for it in
 * each way a program has, through the kernel's own calls, so every answer comes from the hooks as
 * the kernel calls them.
 */

#define pr_fmt(fmt) "hosted_su_guard: " fmt

#include <linux/capability.h>
#include <linux/cred.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/init_syscalls.h>
#include <linux/initrd.h>
#include <linux/kernel.h>
#include <linux/namei.h>
#include <linux/path.h>
#include <linux/slab.h>
#include <linux/stat.h>
#include <linux/string.h>
#include <linux/task_work.h>
#include <linux/uidgid.h>

#include "su_guard.h"

#define SU	"/dsa-su-test"
#define PLAIN	"/dsa-su-test-plain"
/* Two of Android's apps. */
#define ALLOWED	10123
#define OTHER	10124

static int __init stat_held(const char *name, const struct path *held)
{
	struct kstat stat;

	return vfs_getattr(held, &stat, STATX_BASIC_STATS, AT_STATX_SYNC_AS_STAT);
}

static int __init access_held(const char *name, const struct path *held)
{
	return inode_permission(mnt_idmap(held->mnt), d_backing_inode(held->dentry),
				MAY_EXEC | MAY_ACCESS);
}

static int __init open_held(const char *name, const struct path *held)
{
	struct file *file = dentry_open(held, O_RDONLY, current_cred());

	if (IS_ERR(file))
		return PTR_ERR(file);
	fput(file);
	return 0;
}

/* Does look with what the name leads to now. */
static int __init found(const char *name, int (*look)(const char *, const struct path *))
{
	struct path path;
	int err = kern_path(name, LOOKUP_FOLLOW, &path);

	if (err)
		return err;
	err = look(name, &path);
	path_put(&path);
	return err;
}

static int __init stat_named(const char *name, const struct path *held)
{
	return found(name, stat_held);
}

static int __init access_named(const char *name, const struct path *held)
{
	return found(name, access_held);
}

static int __init open_named(const char *name, const struct path *held)
{
	struct file *file = filp_open(name, O_RDONLY, 0);

	if (IS_ERR(file))
		return PTR_ERR(file);
	fput(file);
	return 0;
}

static int __init exec_named(const char *name, const struct path *held)
{
	struct file *file = open_exec(name);

	if (IS_ERR(file))
		return PTR_ERR(file);
	exe_file_allow_write_access(file);
	fput(file);
	return 0;
}

static const struct {
	const char *name;
	int (*look)(const char *name, const struct path *held);
} ways[] __initconst = {
	{ "stat", stat_named },
	{ "access", access_named },
	{ "open", open_named },
	{ "exec", exec_named },
	/* What a program that found the file before can still do with it. */
	{ "stat of the file it holds", stat_held },
	{ "access of the file it holds", access_held },
	{ "open of the file it holds", open_held },
};

/* Whether user gets wanted for the file in each way. */
static bool __init answers(unsigned int user, const char *name, const struct path *held,
			   int wanted, const char *when)
{
	const struct cred *before;
	struct cred *cred = prepare_creds();
	bool right = true;
	unsigned int i;
	int answer;

	if (!cred)
		return false;
	cred->uid = cred->euid = cred->suid = cred->fsuid = KUIDT_INIT(user);
	cred->gid = cred->egid = cred->sgid = cred->fsgid = KGIDT_INIT(user);
	cap_clear(cred->cap_effective);
	cap_clear(cred->cap_permitted);
	before = override_creds(cred);
	for (i = 0; i < ARRAY_SIZE(ways); i++) {
		answer = ways[i].look(name, held);
		if (answer == wanted)
			continue;
		pr_err("%s: user %u: %s of %s gives %d, not %d\n", when, user, ways[i].name,
		       name, answer, wanted);
		right = false;
	}
	put_cred(revert_creds(before));
	return right;
}

/* What the control daemon's write does. */
static bool __init told(const char *commands)
{
	char *text = kstrdup(commands, GFP_KERNEL);
	int err = text ? su_guard_obey(text) : -ENOMEM;

	kfree(text);
	if (err)
		pr_err("the guard refused its commands: %d\n", err);
	return !err;
}

static bool __init fr35_an_app_not_allowed_sees_no_su(const struct path *su,
						      const struct path *plain)
{
	bool right;

	/* As init leaves it before any app runs: nobody is allowed. */
	right = told("path " SU "\nenable\n");
	right &= answers(ALLOWED, SU, su, -ENOENT, "with nobody allowed");
	right &= told("reset\npath " SU "\nallow " __stringify(ALLOWED) "\nenable\n");
	right &= answers(OTHER, SU, su, -ENOENT, "with another app allowed");
	right &= answers(ALLOWED, SU, su, 0, "allowed");
	/* Only su is hidden. */
	right &= answers(OTHER, PLAIN, plain, 0, "a file that is no su");
	return right;
}

static bool __init fr35_turning_the_feature_off_hides_su_at_once(const struct path *su)
{
	bool right;

	right = told("reset\npath " SU "\nallow " __stringify(ALLOWED) "\nenable\n");
	/* The app finds su, and keeps what it found. */
	right &= answers(ALLOWED, SU, su, 0, "on");
	right &= told("reset\npath " SU "\ndisable\n");
	right &= answers(ALLOWED, SU, su, -ENOENT, "turned off");
	return right;
}

static bool __init fr35_a_missing_su_path_does_not_stop_the_rest_of_a_write(const struct path *su)
{
	char wrong[] = "reset\npath " SU "\nenable\nallow nobody\n";
	bool right;
	int err;

	/* The daemon names each place a su may be in: not all of them are there. */
	right = told("reset\npath /dsa-no-such\npath " PLAIN "/su\npath " SU
		     "\nallow " __stringify(ALLOWED) "\nenable\n");
	right &= answers(OTHER, SU, su, -ENOENT, "after a path that is not there");
	right &= answers(ALLOWED, SU, su, 0, "allowed after a path that is not there");
	/* A write with a wrong command changes nothing, not even by the commands before it. */
	err = su_guard_obey(wrong);
	if (err != -EINVAL) {
		pr_err("a wrong command gives %d, not %d\n", err, -EINVAL);
		right = false;
	}
	right &= answers(ALLOWED, SU, su, 0, "after a wrong command");
	right &= answers(OTHER, SU, su, -ENOENT, "after a wrong command");
	return right;
}

/* Makes a file any user may read and run, and finds it. */
static int __init make(const char *name, struct path *path)
{
	struct file *file = filp_open(name, O_CREAT | O_EXCL | O_WRONLY, 0755);

	if (IS_ERR(file))
		return PTR_ERR(file);
	fput(file);
	/*
	 * A file that is still open to write is not run. The thread that starts the kernel puts its
	 * files as its own work, as a program does, and a kernel's thread leaves them to a worker.
	 */
	flush_delayed_fput();
	task_work_run();
	return init_chmod(name, 0755) ?: kern_path(name, 0, path);
}

static int __init su_guard_test(void)
{
	struct path su, plain;
	bool hidden, off, whole;
	int err;

	wait_for_initramfs();
	err = make(SU, &su);
	if (err)
		goto failed;
	err = make(PLAIN, &plain);
	if (err)
		goto put_su;

	hidden = fr35_an_app_not_allowed_sees_no_su(&su, &plain);
	off = fr35_turning_the_feature_off_hides_su_at_once(&su);
	whole = fr35_a_missing_su_path_does_not_stop_the_rest_of_a_write(&su);
	pr_info("%s: su is not there for an app that is not allowed\n",
		hidden ? "PASSED" : "FAILED");
	pr_info("%s: su is gone at once when root is turned off\n", off ? "PASSED" : "FAILED");
	pr_info("%s: a write to the guard is carried out as a whole or not at all\n",
		whole ? "PASSED" : "FAILED");

	told("reset\n");
	path_put(&plain);
	init_unlink(PLAIN);
put_su:
	path_put(&su);
	init_unlink(SU);
failed:
	if (err)
		pr_err("FAILED: no file to look for: %d\n", err);
	return 0;
}
late_initcall(su_guard_test);

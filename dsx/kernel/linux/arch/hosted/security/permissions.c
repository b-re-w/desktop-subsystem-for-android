// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The files of SELinux's permissions, made as somebody asks for one.
 *
 * selinuxfs has a file for each permission of each class of the policy (class/file/perms/read), which
 * holds the permission's number. Linux makes all of them as a policy is loaded, and they stay: with
 * Android's policy some 1800 files, each with an inode and a name of its own, about 1.5 MiB. A program
 * reads the few of the classes it asks about, once.
 *
 * So the folder of a class has its permissions' names, one behind the other, and lists them from there.
 * A file is made when it is looked for and goes when nobody holds it any more. Its name, its number and
 * what is in it are what they were.
 *
 * Linux asks for the names of each class's permissions while it makes the folders of a new policy, and is
 * told of none here, so it makes empty folders. Just before the new folders take the place of the old
 * ones they get their names, and the old names go once the old folders are gone. All of that is under
 * the lock that loading a policy takes.
 */

#include <linux/dcache.h>
#include <linux/err.h>
#include <linux/fs.h>
#include <linux/list.h>
#include <linux/magic.h>
#include <linux/namei.h>
#include <linux/slab.h>
#include <linux/string.h>

struct selinux_policy;

/* As selinuxfs numbers its files: SEL_VEC_MAX + 1 for each class, from SEL_CLASS_INO_OFFSET on. */
#define NUMBERS_OF_A_CLASS	33
#define NUMBERS_FROM		0x04000000

struct permissions {
	struct list_head list;
	struct dentry *folder;		/* once it has the names; selinuxfs holds it */
	unsigned int class;
	unsigned int count;
	char names[];			/* the class's own, and then each permission's */
};

static LIST_HEAD(coming);		/* of the folders that are being made */
static LIST_HEAD(shown);		/* of those that programs see */
static unsigned int classes;		/* that were asked about for the coming ones */

int __real_security_get_classes(struct selinux_policy *policy, char ***names, u32 *count);
int __wrap_security_get_classes(struct selinux_policy *policy, char ***names, u32 *count);
int __real_security_get_permissions(struct selinux_policy *policy, const char *class,
				    char ***names, u32 *count);
int __wrap_security_get_permissions(struct selinux_policy *policy, const char *class,
				    char ***names, u32 *count);
void __real_d_exchange(struct dentry *one, struct dentry *two);
void __wrap_d_exchange(struct dentry *one, struct dentry *two);
void __real_simple_recursive_removal(struct dentry *folder, void (*gone)(struct dentry *));
void __wrap_simple_recursive_removal(struct dentry *folder, void (*gone)(struct dentry *));

static void forget(struct list_head *list)
{
	struct permissions *at, *next;

	list_for_each_entry_safe(at, next, list, list)
		kfree(at);
	INIT_LIST_HEAD(list);
}

static const char *next_name(const char *name)
{
	return name + strlen(name) + 1;
}

static ssize_t read_number(struct file *file, char __user *to, size_t count, loff_t *at)
{
	char text[12];
	int length = scnprintf(text, sizeof(text), "%lu",
			       (file_inode(file)->i_ino - NUMBERS_FROM) % NUMBERS_OF_A_CLASS);

	return simple_read_from_buffer(to, count, at, text, length);
}

static const struct file_operations number_file = {
	.read	= read_number,
	.llseek	= generic_file_llseek,
};

static unsigned long number_of(const struct permissions *of, unsigned int at)
{
	return NUMBERS_FROM + of->class * NUMBERS_OF_A_CLASS + at + 1;
}

/* A folder that is gone is asked for nothing more: the kernel looks at that under the folder's lock. */
static struct dentry *look_up(struct inode *folder, struct dentry *entry, unsigned int flags)
{
	const struct permissions *of = folder->i_private;
	const char *name = next_name(of->names);
	struct inode *inode;
	unsigned int at;

	for (at = 0; at < of->count; at++, name = next_name(name))
		if (strlen(name) == entry->d_name.len && !memcmp(name, entry->d_name.name, entry->d_name.len))
			break;
	if (at == of->count)
		return simple_lookup(folder, entry, flags);
	inode = new_inode(folder->i_sb);
	if (!inode)
		return ERR_PTR(-ENOMEM);
	inode->i_mode = S_IFREG | 0444;
	inode->i_ino = number_of(of, at);
	inode->i_fop = &number_file;
	simple_inode_init_ts(inode);
	spin_lock(&entry->d_lock);
	entry->d_flags |= DCACHE_DONTCACHE;
	spin_unlock(&entry->d_lock);
	d_add(entry, inode);
	return NULL;
}

static int list_names(struct file *file, struct dir_context *to)
{
	const struct permissions *of = file_inode(file)->i_private;
	const char *name = next_name(of->names);
	unsigned int at;

	if (!dir_emit_dots(file, to))
		return 0;
	for (at = 0; at < of->count; at++, name = next_name(name)) {
		if (at + 2 < to->pos)
			continue;
		if (!dir_emit(to, name, strlen(name), number_of(of, at), DT_REG))
			break;
		to->pos = at + 3;
	}
	return 0;
}

static const struct inode_operations names_folder = {
	.lookup	= look_up,
};

static const struct file_operations names_listed = {
	.read		= generic_read_dir,
	.iterate_shared	= list_names,
	.llseek		= generic_file_llseek,
	.fsync		= noop_fsync,
};

/* The first thing selinuxfs asks as it makes the folders of a policy. Those of one that failed go. */
int __wrap_security_get_classes(struct selinux_policy *policy, char ***names, u32 *count)
{
	forget(&coming);
	classes = 0;
	return __real_security_get_classes(policy, names, count);
}

int __wrap_security_get_permissions(struct selinux_policy *policy, const char *class,
				    char ***names, u32 *count)
{
	int error = __real_security_get_permissions(policy, class, names, count);
	size_t length = strlen(class) + 1;
	struct permissions *made;
	unsigned int at;
	char *to;

	if (error)
		return error;
	for (at = 0; at < *count; at++)
		length += strlen((*names)[at]) + 1;
	made = kmalloc(struct_size(made, names, length), GFP_KERNEL);
	if (made) {
		made->folder = NULL;
		made->class = ++classes;
		made->count = *count;
		to = made->names + strscpy(made->names, class, length) + 1;
		for (at = 0; at < *count; at++)
			to += strscpy(to, (*names)[at], made->names + length - to) + 1;
		list_add_tail(&made->list, &coming);
	}
	for (at = 0; at < *count; at++)
		kfree((*names)[at]);
	*count = 0;
	if (made)
		return 0;
	kfree(*names);
	return -ENOMEM;
}

/* The folder `name` in `in`, which selinuxfs made and holds. */
static struct dentry *folder_of(struct dentry *in, const char *name)
{
	struct qstr words = QSTR(name);
	struct dentry *found = try_lookup_noperm(&words, in);

	if (IS_ERR_OR_NULL(found))
		return NULL;
	dput(found);
	return found;
}

/* The new classes are about to be seen in the place of the old ones, and nobody has seen them yet. */
static void give_names(struct dentry *new)
{
	struct permissions *at;

	list_for_each_entry(at, &coming, list) {
		struct dentry *class = folder_of(new, at->names);
		struct dentry *folder = class ? folder_of(class, "perms") : NULL;

		if (WARN_ON_ONCE(!folder))
			continue;
		at->folder = folder;
		d_inode(folder)->i_private = at;
		d_inode(folder)->i_op = &names_folder;
		d_inode(folder)->i_fop = &names_listed;
	}
}

void __wrap_d_exchange(struct dentry *one, struct dentry *two)
{
	if (one->d_sb->s_magic == SELINUX_MAGIC && !strcmp(one->d_name.name, "class")) {
		LIST_HEAD(old);

		give_names(one);
		/* What was shown is what is removed next. */
		list_splice_init(&shown, &old);
		list_splice_init(&coming, &shown);
		list_splice(&old, &coming);
	}
	__real_d_exchange(one, two);
}

/*
 * Linux lets go of each file it removes, as it holds all it made. Of ours it holds none, so each that a
 * program has open is held for it first. A folder that is marked as gone makes no new ones.
 */
static void hold_files(struct dentry *folder)
{
	struct dentry *file;

	inode_lock(d_inode(folder));
	d_inode(folder)->i_flags |= S_DEAD;
	spin_lock(&folder->d_lock);
	hlist_for_each_entry(file, &folder->d_children, d_sib) {
		spin_lock_nested(&file->d_lock, DENTRY_D_LOCK_NESTED);
		if (simple_positive(file))
			dget_dlock(file);
		spin_unlock(&file->d_lock);
	}
	spin_unlock(&folder->d_lock);
	inode_unlock(d_inode(folder));
}

void __wrap_simple_recursive_removal(struct dentry *folder, void (*gone)(struct dentry *))
{
	struct permissions *at;
	bool ours = folder->d_sb->s_magic == SELINUX_MAGIC;

	/* After the exchange, the names that are not shown are those of the folders that go. */
	if (ours)
		list_for_each_entry(at, &coming, list)
			if (at->folder)
				hold_files(at->folder);
	__real_simple_recursive_removal(folder, gone);
	if (ours)
		forget(&coming);
}

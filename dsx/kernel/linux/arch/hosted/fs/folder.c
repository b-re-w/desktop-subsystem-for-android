// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A folder of the host as a file system: "mount -t hosted <name> <where>", where <name> is
 * what the host process calls the folder.
 *
 * A file here is the host's file. Each call asks the host, which answers with its own file
 * calls, so what another program of the host writes is what the guest reads next, and the
 * host's cache of the file is the only one. Nothing is kept here but names that were found
 * and what the host last said of them, and a name is asked for again when a path ends at it.
 *
 * The host knows a file by its path from the folder. What it says of a file has an id and the
 * moment it was made, which together tell one file from the next of the same name.
 *
 * A write is the host's write in the same way: nothing waits here to be written later. Whose a
 * file is and its mode are the mount's, except that the host knows whether it may be written.
 *
 * Files in a process's memory are in pages.c.
 */

#include <linux/cred.h>
#include <linux/dcache.h>
#include <linux/fs.h>
#include <linux/fs_context.h>
#include <linux/fs_parser.h>
#include <linux/init.h>
#include <linux/limits.h>
#include <linux/mm.h>
#include <linux/namei.h>
#include <linux/sched/signal.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/splice.h>
#include <linux/statfs.h>
#include <linux/string.h>
#include <linux/time64.h>
#include <linux/uio.h>

#include <asm/host.h>
#include <asm/pass.h>

#include "folder.h"

#define FOLDER_MAGIC	0x44535846	/* "DSXF" */

/* The most that one call reads, and the room for the names of a folder in one call. */
#define READ_MOST	(64UL << 10)
#define WRITE_MOST	(64UL << 10)
#define LIST_ROOM	(16UL << 10)

struct folder {
	/* The host's number for the folder. */
	unsigned long number;
	/* Whose the files are, for the guest: the host has no owners the guest knows. */
	kuid_t uid;
	kgid_t gid;
};

static const struct inode_operations folder_inode_operations;
static const struct inode_operations file_inode_operations;
static const struct file_operations folder_operations;
static const struct file_operations file_operations;

static struct folder *folder_of(struct super_block *sb)
{
	return sb->s_fs_info;
}

/*
 * Puts in `answer` what `call` of the host answers, a call about the file `dentry` names: it
 * has the folder's number and the path with its length as `folder`, `path` and `length`.
 */
#define ASK(answer, dentry, call)						\
do {										\
	unsigned long folder = folder_of((dentry)->d_sb)->number;		\
	char *room = __getname();						\
										\
	if (room) {								\
		char *path = dentry_path_raw(dentry, room, PATH_MAX);		\
										\
		if (IS_ERR(path)) {						\
			answer = PTR_ERR(path);					\
		} else {							\
			unsigned long length = strlen(path);			\
										\
			answer = hosted_host->call;				\
		}								\
		__putname(room);						\
	} else {								\
		answer = -ENOMEM;						\
	}									\
} while (0)

/* What the file is that `dentry` names. */
static int ask(struct dentry *dentry, struct hosted_about *about)
{
	long answer;

	ASK(answer, dentry, file_look(folder, path, length, about));
	return answer;
}

/*
 * The host may find a file by a spelling that is not its own. To give it that spelling is a
 * change of its name, so when a file is to be given the name of `dentry`, only a file that is
 * spelled so has it: 1 then, 0 when not, or an error.
 */
static int is_spelled(struct dentry *dentry)
{
	long answer;

	ASK(answer, dentry, file_is_spelled(folder, path, length));
	return answer;
}

static umode_t mode_of(const struct hosted_about *about)
{
	umode_t mode = about->kind == HOSTED_FOLDER ? S_IFDIR | 0770 : S_IFREG | 0660;

	return about->read_only ? mode & ~0222 : mode;
}

/* Whether what the host says is of the file that `inode` stands for. */
static bool is_same(struct inode *inode, const struct hosted_about *about)
{
	return inode->i_ino == about->id &&
	       (long)inode->i_private == about->born &&
	       S_ISDIR(inode->i_mode) == (about->kind == HOSTED_FOLDER);
}

static void learn(struct inode *inode, const struct hosted_about *about)
{
	spin_lock(&inode->i_lock);
	inode->i_mode = mode_of(about);
	i_size_write(inode, about->size);
	inode->i_blocks = DIV_ROUND_UP_ULL(about->size, 512);
	set_nlink(inode, about->links);
	inode_set_atime_to_ts(inode, ns_to_timespec64(about->read));
	inode_set_mtime_to_ts(inode, ns_to_timespec64(about->changed));
	inode_set_ctime_to_ts(inode, ns_to_timespec64(about->changed));
	spin_unlock(&inode->i_lock);
}

/*
 * The host has said what `inode` is while a path was followed to it. The same system call
 * often wants just that next, as stat does, and need not ask again. A task that makes no
 * system calls has no moment at which this ends, so it asks each time.
 */
static void remember_told(struct inode *inode)
{
	if (!(current->flags & (PF_KTHREAD | PF_USER_WORKER)))
		current_thread_info()->told = inode;
}

/* Whether the host was asked in this system call. What it said then is used once. */
static bool was_told(struct inode *inode)
{
	bool told = current_thread_info()->told == inode;

	current_thread_info()->told = NULL;
	return told;
}

static int test_inode(struct inode *inode, void *about)
{
	return is_same(inode, about);
}

static int set_inode(struct inode *inode, void *data)
{
	const struct hosted_about *about = data;

	inode->i_ino = about->id;
	inode->i_private = (void *)about->born;
	inode->i_mode = mode_of(about);
	return 0;
}

static struct inode *inode_for(struct super_block *sb, struct hosted_about *about)
{
	struct inode *inode = iget5_locked(sb, about->id, test_inode, set_inode, about);

	if (!inode)
		return ERR_PTR(-ENOMEM);
	learn(inode, about);
	if (inode->i_state & I_NEW) {
		inode->i_mapping->a_ops = &folder_pages_operations;
		inode->i_uid = folder_of(sb)->uid;
		inode->i_gid = folder_of(sb)->gid;
		if (S_ISDIR(inode->i_mode)) {
			inode->i_op = &folder_inode_operations;
			inode->i_fop = &folder_operations;
		} else {
			inode->i_op = &file_inode_operations;
			inode->i_fop = &file_operations;
		}
		unlock_new_inode(inode);
	}
	return inode;
}

static struct dentry *folder_lookup(struct inode *dir, struct dentry *dentry, unsigned int flags)
{
	struct hosted_about about;
	struct inode *inode = NULL;
	int answer;

	if (dentry->d_name.len > NAME_MAX)
		return ERR_PTR(-ENAMETOOLONG);
	answer = ask(dentry, &about);
	if (!answer && (flags & LOOKUP_RENAME_TARGET)) {
		int spelled = is_spelled(dentry);

		if (spelled <= 0)
			answer = spelled ?: -ENOENT;
	}
	if (!answer) {
		inode = inode_for(dir->i_sb, &about);
		if (!IS_ERR(inode))
			remember_told(inode);
	} else if (answer != -ENOENT) {
		return ERR_PTR(answer);
	}
	return d_splice_alias(inode, dentry);
}

/*
 * Whether the name still leads to the file it did. The host is asked where a path ends, with
 * the whole path, so a name on the way that has come to mean something else is found out too.
 */
static int still_there(struct dentry *dentry, unsigned int flags)
{
	struct inode *inode = d_inode_rcu(dentry);
	struct hosted_about about;
	int answer;

	/* That there is no such file is asked again each time. */
	if (!inode)
		return 0;
	if ((flags & LOOKUP_PARENT) && !(flags & LOOKUP_REVAL))
		return 1;
	if (flags & LOOKUP_RCU)
		return -ECHILD;
	answer = ask(dentry, &about);
	if (answer == -ENOMEM)
		return answer;
	if (answer || !is_same(inode, &about))
		return 0;
	if ((flags & LOOKUP_RENAME_TARGET) && !is_spelled(dentry))
		return 0;
	learn(inode, &about);
	remember_told(inode);
	return 1;
}

static int folder_revalidate(struct inode *dir, const struct qstr *name, struct dentry *dentry,
			     unsigned int flags)
{
	return still_there(dentry, flags);
}

static const struct dentry_operations folder_dentry_operations = {
	.d_revalidate		= folder_revalidate,
	.d_weak_revalidate	= still_there,
};

static int folder_getattr(struct mnt_idmap *idmap, const struct path *path, struct kstat *stat,
			  u32 mask, unsigned int flags)
{
	struct inode *inode = d_inode(path->dentry);
	struct hosted_about about;

	/* A file whose name is gone, but which is still open, is what it last was. */
	if (!was_told(inode) && !ask(path->dentry, &about) && is_same(inode, &about))
		learn(inode, &about);
	generic_fillattr(idmap, mask, inode, stat);
	return 0;
}

/* Has the host open the file that `dentry` names, and puts its number for it in `open`. */
static int open_by_name(struct dentry *dentry, unsigned long how, unsigned long *open)
{
	struct inode *inode = d_inode(dentry);
	struct hosted_about about;
	long answer;

	ASK(answer, dentry, file_open(folder, path, length, how, &about, open));
	/* The file went between finding its name and this: the name is looked for again. */
	if (answer == -ENOENT)
		return -ESTALE;
	if (answer)
		return answer;
	if (!is_same(inode, &about)) {
		hosted_host->file_close(*open);
		return -ESTALE;
	}
	learn(inode, &about);
	return 0;
}

static int host_open(struct inode *inode, struct file *file)
{
	unsigned long how = 0;
	unsigned long open;
	int answer;

	if (file->f_mode & FMODE_READ)
		how |= HOSTED_READ;
	if (file->f_mode & FMODE_WRITE)
		how |= HOSTED_WRITE;
	answer = open_by_name(file->f_path.dentry, how, &open);
	if (!answer)
		file->private_data = (void *)open;
	return answer;
}

static int host_release(struct inode *inode, struct file *file)
{
	hosted_host->file_close((unsigned long)file->private_data);
	return 0;
}

static ssize_t file_read_iter(struct kiocb *iocb, struct iov_iter *to)
{
	unsigned long open = (unsigned long)iocb->ki_filp->private_data;
	size_t room = min_t(size_t, iov_iter_count(to), READ_MOST);
	ssize_t done = 0;
	long answer = 0;
	char *bytes;

	if (!room)
		return 0;
	bytes = kvmalloc(room, GFP_KERNEL);
	if (!bytes)
		return -ENOMEM;
	while (iov_iter_count(to)) {
		size_t asked = min(iov_iter_count(to), room);
		size_t copied;

		if (fatal_signal_pending(current)) {
			answer = -EINTR;
			break;
		}
		answer = hosted_host->file_read(open, iocb->ki_pos, bytes, asked);
		if (answer <= 0)
			break;
		copied = copy_to_iter(bytes, answer, to);
		iocb->ki_pos += copied;
		done += copied;
		if (copied != answer) {
			answer = -EFAULT;
			break;
		}
		/* The file ended. */
		if (copied != asked)
			break;
	}
	kvfree(bytes);
	return done ? done : answer;
}

bool hosted_folder_open(struct file *file, unsigned long *open)
{
	if (file->f_op != &file_operations)
		return false;
	*open = (unsigned long)file->private_data;
	return true;
}

/* Asks the host what an open file is now, which it knows also when the file's name is gone. */
int folder_refresh(struct file *file)
{
	struct hosted_about about;
	long answer = hosted_host->file_about((unsigned long)file->private_data, &about);

	if (!answer)
		learn(file_inode(file), &about);
	return answer;
}

static ssize_t file_write_iter(struct kiocb *iocb, struct iov_iter *from)
{
	struct file *file = iocb->ki_filp;
	struct inode *inode = file_inode(file);
	unsigned long open = (unsigned long)file->private_data;
	bool at_end = iocb->ki_flags & IOCB_APPEND;
	ssize_t done = 0;
	ssize_t answer = 0;
	char *bytes = NULL;
	size_t room;

	inode_lock(inode);
	/* Another program of the host may have moved the end, which the limits count from. */
	if (at_end)
		answer = folder_refresh(file);
	if (!answer)
		answer = generic_write_checks(iocb, from);
	if (answer <= 0)
		goto out;
	room = min_t(size_t, iov_iter_count(from), WRITE_MOST);
	bytes = kvmalloc(room, GFP_KERNEL);
	if (!bytes) {
		answer = -ENOMEM;
		goto out;
	}
	while (iov_iter_count(from)) {
		size_t asked = min(iov_iter_count(from), room);
		size_t copied;

		if (fatal_signal_pending(current)) {
			answer = -EINTR;
			break;
		}
		copied = copy_from_iter(bytes, asked, from);
		if (!copied) {
			answer = -EFAULT;
			break;
		}
		answer = hosted_host->file_write(open, at_end ? HOSTED_END : iocb->ki_pos, bytes,
						 copied);
		if (answer <= 0)
			break;
		iocb->ki_pos += answer;
		done += answer;
		if (answer != copied || copied != asked)
			break;
	}
	/* Where the end is now, the host knows: it put the bytes there. */
	if (done && at_end && !folder_refresh(file)) {
		iocb->ki_pos = i_size_read(inode);
	} else if (done && iocb->ki_pos > i_size_read(inode)) {
		spin_lock(&inode->i_lock);
		i_size_write(inode, iocb->ki_pos);
		spin_unlock(&inode->i_lock);
	}
out:
	inode_unlock(inode);
	kvfree(bytes);
	return done ? generic_write_sync(iocb, done) : answer;
}

static long file_fallocate(struct file *file, int mode, loff_t offset, loff_t length)
{
	struct inode *inode = file_inode(file);
	long answer;

	if (mode)
		return -EOPNOTSUPP;
	inode_lock(inode);
	answer = inode_newsize_ok(inode, offset + length);
	if (!answer)
		answer = hosted_host->file_reserve((unsigned long)file->private_data, offset,
						   length);
	if (!answer)
		answer = folder_refresh(file);
	inode_unlock(inode);
	return answer;
}

static int host_fsync(struct file *file, loff_t from, loff_t to, int datasync)
{
	struct inode *inode = file_inode(file);
	int error = 0;

	/* The host learns which pages programs wrote when they have them no more. */
	if (READ_ONCE(folder_inode(inode)->written)) {
		filemap_invalidate_lock(inode->i_mapping);
		error = folder_let_go(inode, true);
		filemap_invalidate_unlock(inode->i_mapping);
	}
	return error ?: hosted_host->file_sync((unsigned long)file->private_data);
}

/* Where the file ends is the host's to say, and another program may have moved it. */
static loff_t file_llseek(struct file *file, loff_t offset, int whence)
{
	if (whence != SEEK_SET && whence != SEEK_CUR) {
		int answer = folder_refresh(file);

		if (answer)
			return answer;
	}
	return generic_file_llseek(file, offset, whence);
}

static int folder_iterate(struct file *file, struct dir_context *ctx)
{
	unsigned long open = (unsigned long)file->private_data;
	long answer;
	char *names;

	if (!dir_emit_dots(file, ctx))
		return 0;
	names = kmalloc(LIST_ROOM, GFP_KERNEL);
	if (!names)
		return -ENOMEM;
	for (;;) {
		long at = 0;

		answer = hosted_host->file_list(open, ctx->pos - 2, names, LIST_ROOM);
		if (answer <= 0)
			break;
		while (at < answer) {
			const struct hosted_name *name = (const void *)(names + at);

			if (!dir_emit(ctx, name->name, name->length, name->id,
				      name->kind == HOSTED_FOLDER ? DT_DIR : DT_REG)) {
				answer = 0;
				goto out;
			}
			ctx->pos++;
			at += ALIGN(sizeof(*name) + name->length, 8);
		}
	}
out:
	kfree(names);
	return answer;
}

/*
 * Makes a file or a folder of `kind`. The mode the program asks for is not the host's to keep,
 * and one that forbids writing would be in the way of the open that made the file.
 */
static int make(struct inode *dir, struct dentry *dentry, unsigned long kind)
{
	struct hosted_about about;
	struct inode *inode;
	long answer;

	ASK(answer, dentry, file_make(folder, path, length, kind, &about));
	if (answer)
		return answer;
	inode = inode_for(dir->i_sb, &about);
	if (IS_ERR(inode))
		return PTR_ERR(inode);
	d_instantiate(dentry, inode);
	return 0;
}

static int folder_create(struct mnt_idmap *idmap, struct inode *dir, struct dentry *dentry,
			 umode_t mode, bool exclusive)
{
	struct hosted_about about;
	int answer = make(dir, dentry, HOSTED_FILE);

	/*
	 * A program of the host made one just now, which is as good when the program here does
	 * not need to be first: the name is looked for again. Or what is there is not shown to
	 * the guest, such as a link out of the folder.
	 */
	if (answer == -EEXIST && !exclusive)
		return ask(dentry, &about) ? -EACCES : -ESTALE;
	return answer;
}

static struct dentry *folder_mkdir(struct mnt_idmap *idmap, struct inode *dir,
				   struct dentry *dentry, umode_t mode)
{
	return ERR_PTR(make(dir, dentry, HOSTED_FOLDER));
}

static int folder_unlink(struct inode *dir, struct dentry *dentry)
{
	struct inode *inode = d_inode(dentry);
	long answer;

	ASK(answer, dentry, file_remove(folder, path, length, HOSTED_FILE));
	if (!answer && inode->i_nlink)
		drop_nlink(inode);
	return answer;
}

static int folder_rmdir(struct inode *dir, struct dentry *dentry)
{
	long answer;

	ASK(answer, dentry, file_remove(folder, path, length, HOSTED_FOLDER));
	if (!answer)
		clear_nlink(d_inode(dentry));
	return answer;
}

static int folder_rename(struct mnt_idmap *idmap, struct inode *old_dir, struct dentry *old,
			 struct inode *new_dir, struct dentry *new, unsigned int flags)
{
	unsigned long replace = !(flags & RENAME_NOREPLACE);
	struct inode *gone = d_inode(new);
	char *room, *to;
	long answer;

	if (flags & ~RENAME_NOREPLACE)
		return -EINVAL;
	room = __getname();
	if (!room)
		return -ENOMEM;
	to = dentry_path_raw(new, room, PATH_MAX);
	if (IS_ERR(to))
		answer = PTR_ERR(to);
	else
		ASK(answer, old, file_rename(folder, path, length, to, strlen(to), replace));
	__putname(room);
	if (!answer && gone) {
		if (S_ISDIR(gone->i_mode))
			clear_nlink(gone);
		else if (gone->i_nlink)
			drop_nlink(gone);
	}
	return answer;
}

/* The caller has the mapping's invalidate lock: no page of the file comes back meanwhile. */
static int resize_locked(struct dentry *dentry, const struct iattr *change)
{
	struct inode *inode = d_inode(dentry);
	struct file *file = change->ia_valid & ATTR_FILE ? change->ia_file : NULL;
	unsigned long open;
	long answer;

	/* The host shortens no file that programs have pages of. */
	answer = folder_let_go(inode, true);
	if (answer)
		return answer;
	if (file && (file->f_mode & FMODE_WRITE)) {
		answer = hosted_host->file_resize((unsigned long)file->private_data,
						  change->ia_size);
	} else {
		answer = open_by_name(dentry, HOSTED_WRITE, &open);
		if (answer)
			return answer;
		answer = hosted_host->file_resize(open, change->ia_size);
		hosted_host->file_close(open);
	}
	if (!answer) {
		spin_lock(&inode->i_lock);
		i_size_write(inode, change->ia_size);
		spin_unlock(&inode->i_lock);
		/* A process's own copies of pages go too, where the file ends before them. */
		truncate_pagecache(inode, change->ia_size);
	}
	return answer;
}

static int resize(struct dentry *dentry, const struct iattr *change)
{
	struct address_space *mapping = d_inode(dentry)->i_mapping;
	int answer;

	filemap_invalidate_lock(mapping);
	answer = resize_locked(dentry, change);
	filemap_invalidate_unlock(mapping);
	return answer;
}

static int host_setattr(struct mnt_idmap *idmap, struct dentry *dentry, struct iattr *change)
{
	struct inode *inode = d_inode(dentry);
	unsigned int valid = change->ia_valid;
	struct hosted_about about;
	long answer = setattr_prepare(idmap, dentry, change);

	if (answer)
		return answer;
	/* Whose the files are is the mount's. */
	if (i_uid_needs_update(idmap, change, inode) || i_gid_needs_update(idmap, change, inode))
		return -EPERM;
	if (valid & ATTR_SIZE) {
		answer = resize(dentry, change);
		if (answer)
			return answer;
		/* The host notes the time of that itself. */
		if (!(valid & ATTR_MTIME_SET))
			valid &= ~ATTR_MTIME;
	}
	if (valid & (ATTR_ATIME | ATTR_MTIME)) {
		long read = HOSTED_STAYS, changed = HOSTED_STAYS;

		if (valid & ATTR_ATIME)
			read = timespec64_to_ns(&change->ia_atime);
		if (valid & ATTR_MTIME)
			changed = timespec64_to_ns(&change->ia_mtime);
		ASK(answer, dentry, file_set_times(folder, path, length, inode->i_ino, read, changed));
		if (answer)
			return answer;
		/* Also for a file without a name, which the host is not asked about below. */
		if (valid & ATTR_ATIME)
			inode_set_atime_to_ts(inode, change->ia_atime);
		if (valid & ATTR_MTIME)
			inode_set_mtime_to_ts(inode, change->ia_mtime);
	}
	/* Of the mode, the host keeps whether a file may be written. */
	if ((valid & ATTR_MODE) && S_ISREG(inode->i_mode) &&
	    !(change->ia_mode & 0222) != !(inode->i_mode & 0222)) {
		ASK(answer, dentry,
		    file_set_read_only(folder, path, length, inode->i_ino,
				       !(change->ia_mode & 0222)));
		if (answer)
			return answer;
		spin_lock(&inode->i_lock);
		inode->i_mode ^= 0220;
		spin_unlock(&inode->i_lock);
	}
	if ((valid & (ATTR_ATIME | ATTR_MTIME | ATTR_MODE)) && !ask(dentry, &about) &&
	    is_same(inode, &about))
		learn(inode, &about);
	return 0;
}

static int folder_statfs(struct dentry *dentry, struct kstatfs *space)
{
	unsigned long total, free;
	long answer = hosted_host->folder_space(folder_of(dentry->d_sb)->number, &total, &free);

	if (answer)
		return answer;
	space->f_type = FOLDER_MAGIC;
	space->f_bsize = PAGE_SIZE;
	space->f_blocks = total >> PAGE_SHIFT;
	space->f_bfree = free >> PAGE_SHIFT;
	space->f_bavail = free >> PAGE_SHIFT;
	space->f_namelen = NAME_MAX;
	return 0;
}

static int folder_show_options(struct seq_file *m, struct dentry *root)
{
	struct folder *folder = folder_of(root->d_sb);

	seq_printf(m, ",uid=%u,gid=%u", from_kuid_munged(&init_user_ns, folder->uid),
		   from_kgid_munged(&init_user_ns, folder->gid));
	return 0;
}

static const struct inode_operations folder_inode_operations = {
	.lookup		= folder_lookup,
	.create		= folder_create,
	.mkdir		= folder_mkdir,
	.unlink		= folder_unlink,
	.rmdir		= folder_rmdir,
	.rename		= folder_rename,
	.getattr	= folder_getattr,
	.setattr	= host_setattr,
};

static const struct inode_operations file_inode_operations = {
	.getattr	= folder_getattr,
	.setattr	= host_setattr,
};

static const struct file_operations folder_operations = {
	.open		= host_open,
	.release	= host_release,
	.iterate_shared	= folder_iterate,
	.llseek		= generic_file_llseek,
	.read		= generic_read_dir,
	.fsync		= host_fsync,
};

static const struct file_operations file_operations = {
	.open		= host_open,
	.release	= host_release,
	.read_iter	= file_read_iter,
	.write_iter	= file_write_iter,
	.mmap		= folder_mmap,
	.fallocate	= file_fallocate,
	.fsync		= host_fsync,
	.splice_read	= copy_splice_read,
	.splice_write	= iter_file_splice_write,
	.llseek		= file_llseek,
};

static struct kmem_cache *folder_inodes;

static void folder_inode_once(void *made)
{
	struct folder_inode *folder = made;

	inode_init_once(&folder->inode);
	xa_init(&folder->pieces);
	mutex_init(&folder->showing);
}

static struct inode *folder_alloc_inode(struct super_block *sb)
{
	struct folder_inode *folder = alloc_inode_sb(sb, folder_inodes, GFP_KERNEL);

	if (!folder)
		return NULL;
	folder->written = false;
	return &folder->inode;
}

static void folder_free_inode(struct inode *inode)
{
	kmem_cache_free(folder_inodes, folder_inode(inode));
}

static void folder_evict_inode(struct inode *inode)
{
	truncate_inode_pages_final(inode->i_mapping);
	folder_let_go_at_end(inode);
	clear_inode(inode);
}

static const struct super_operations folder_super_operations = {
	.alloc_inode	= folder_alloc_inode,
	.free_inode	= folder_free_inode,
	.evict_inode	= folder_evict_inode,
	.statfs		= folder_statfs,
	.show_options	= folder_show_options,
};

static int folder_fill_super(struct super_block *sb, struct fs_context *fc)
{
	struct folder *folder = folder_of(sb);
	struct hosted_about about;
	struct inode *inode;
	long answer;

	sb->s_magic = FOLDER_MAGIC;
	sb->s_maxbytes = MAX_LFS_FILESIZE;
	sb->s_blocksize = PAGE_SIZE;
	sb->s_blocksize_bits = PAGE_SHIFT;
	sb->s_time_gran = 1;
	/* Times go to the host in nanoseconds, in one word. */
	sb->s_time_min = LONG_MIN / NSEC_PER_SEC + 1;
	sb->s_time_max = LONG_MAX / NSEC_PER_SEC - 1;
	sb->s_op = &folder_super_operations;
	set_default_d_op(sb, &folder_dentry_operations);

	answer = hosted_host->file_look(folder->number, "/", 1, &about);
	if (answer)
		return answer;
	if (about.kind != HOSTED_FOLDER)
		return -ENOTDIR;
	inode = inode_for(sb, &about);
	if (IS_ERR(inode))
		return PTR_ERR(inode);
	sb->s_root = d_make_root(inode);
	return sb->s_root ? 0 : -ENOMEM;
}

enum { OPT_UID, OPT_GID };

static const struct fs_parameter_spec folder_parameters[] = {
	fsparam_uid("uid", OPT_UID),
	fsparam_gid("gid", OPT_GID),
	{}
};

static int folder_parse_param(struct fs_context *fc, struct fs_parameter *param)
{
	struct folder *folder = fc->s_fs_info;
	struct fs_parse_result result;
	int option = fs_parse(fc, folder_parameters, param, &result);

	if (option < 0)
		return option;
	if (option == OPT_UID)
		folder->uid = result.uid;
	else
		folder->gid = result.gid;
	return 0;
}

static int folder_is_same(struct super_block *sb, struct fs_context *fc)
{
	struct folder *have = folder_of(sb), *want = fc->s_fs_info;

	return have->number == want->number && uid_eq(have->uid, want->uid) &&
	       gid_eq(have->gid, want->gid);
}

/*
 * A folder that is mounted already is the same file system in its second place, as a disk is:
 * each file is one inode, so the kernel knows every mapping of it when it cuts the file. Only a
 * mount that gives the files to someone else is a file system of its own.
 */
static int folder_get_tree(struct fs_context *fc)
{
	struct folder *folder = fc->s_fs_info;
	struct super_block *sb;
	long answer;
	int error;

	if (!fc->source)
		return invalf(fc, "the name of the host's folder is missing");
	answer = hosted_host->folder_find(fc->source, strlen(fc->source));
	if (answer < 0)
		return answer;
	folder->number = answer;

	sb = sget_fc(fc, folder_is_same, set_anon_super_fc);
	if (IS_ERR(sb))
		return PTR_ERR(sb);
	if (!sb->s_root) {
		error = folder_fill_super(sb, fc);
		if (error) {
			deactivate_locked_super(sb);
			return error;
		}
		sb->s_flags |= SB_ACTIVE;
	} else if (sb_rdonly(sb) && !(fc->sb_flags & SB_RDONLY)) {
		/* The place it had before stays one to read from: its own mount says so. */
		WRITE_ONCE(sb->s_flags, sb->s_flags & ~SB_RDONLY);
	}
	fc->root = dget(sb->s_root);
	return 0;
}

static void folder_free_context(struct fs_context *fc)
{
	kfree(fc->s_fs_info);
}

static const struct fs_context_operations folder_context_operations = {
	.parse_param	= folder_parse_param,
	.get_tree	= folder_get_tree,
	.free		= folder_free_context,
};

static int folder_init_context(struct fs_context *fc)
{
	struct folder *folder = kzalloc(sizeof(*folder), GFP_KERNEL);

	if (!folder)
		return -ENOMEM;
	folder->uid = GLOBAL_ROOT_UID;
	folder->gid = GLOBAL_ROOT_GID;
	fc->s_fs_info = folder;
	fc->ops = &folder_context_operations;
	return 0;
}

static void folder_kill_sb(struct super_block *sb)
{
	struct folder *folder = folder_of(sb);

	kill_anon_super(sb);
	kfree(folder);
}

static struct file_system_type folder_type = {
	.name			= "hosted",
	.init_fs_context	= folder_init_context,
	.parameters		= folder_parameters,
	.kill_sb		= folder_kill_sb,
};

static int __init folder_init(void)
{
	folder_inodes = kmem_cache_create("folder_inode", sizeof(struct folder_inode), 0,
					  SLAB_RECLAIM_ACCOUNT | SLAB_ACCOUNT, folder_inode_once);
	if (!folder_inodes)
		return -ENOMEM;
	return register_filesystem(&folder_type);
}
fs_initcall(folder_init);

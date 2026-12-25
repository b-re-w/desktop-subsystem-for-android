// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The pages of files that ext4 has blocks for and the host has no room for yet: what programs were given
 * by fallocate and wrote nothing to, and zeros that the host let go of.
 *
 * The host's file of such a page has a hole there and takes no room, as it takes only what is written.
 * So the host says that this room is free, and it would be given to the next program that asks as well.
 * It is counted here until the page is written or the file lets go of it, and taken off what the host
 * says is free (taken.c).
 *
 * Which pages they are the host knows after a crash too: they are the holes of its files under ext4's
 * blocks. What has to be remembered is only which files to ask it about. Each of those has a name in a
 * folder of the ext4, its number, which only the ext4's own mount shows:
 *
 *  - The name is made before ext4 gives the file its blocks. ext4's journal has the two in this order, so a
 *    crash leaves both, or the name alone, or neither.
 *  - Where the host lets go of room that ext4 keeps blocks for, the host does so at once, and ext4's
 *    journal is written later. So the name is on ext4's disk first. That is one more commit of the
 *    journal for a file at most, from when it is opened until all have closed it.
 *  - The name goes once nobody has the file open, no such page is left and the host's disk has what was
 *    written to them. It is made and taken away once however many pages there are.
 *  - A name that is there for nothing costs one look as the file system is mounted, and goes then.
 *
 * A file without a name may have such pages after a crash as well: they never got to the host, or the file
 * was cut and grew again and ext4's disk did not have the cut yet. Nobody was given their room, so
 * they are asked for as new ones before the file is written there (data_stale()). Until then the file
 * system says that this much more is free than it would with them.
 *
 * So a mount asks the host about the files with a name and no others. When an ext4 goes back to what it
 * was before a checkpoint, the names do too, and the host's files have before that (checkpoint.c).
 */

#include <linux/cred.h>
#include <linux/dcache.h>
#include <linux/err.h>
#include <linux/fs.h>
#include <linux/kstrtox.h>
#include <linux/limits.h>
#include <linux/maple_tree.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/mount.h>
#include <linux/namei.h>
#include <linux/printk.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/string.h>

#include <asm/host.h>

#include "checkpoint.h"
#include "given.h"
#include "grow.h"

/* A file that may lose its name. */
#define UNNEEDED	XA_MARK_0

struct given_file {
	struct maple_tree pages;
	/*
	 * Whether it has a name in the folder, and whether that is on ext4's disk for sure. Who holds the
	 * file may find the second out, and nobody takes either back while it is held.
	 */
	bool named, durable;
	/* Those who need the name whether there are pages or not. */
	unsigned int holds;
	/* How often such pages were written, and how many of these times the host's disk has. */
	u64 writes, synced;
};

static void given_work(struct work_struct *work);

void given_begin(struct given *given)
{
	atomic64_set(&given->bytes, 0);
	mutex_init(&given->lock);
	mutex_init(&given->names_lock);
	xa_init(&given->files);
	INIT_WORK(&given->work, given_work);
}

static void file_free(struct given_file *file)
{
	mtree_destroy(&file->pages);
	kfree(file);
}

void given_end(struct given *given)
{
	struct given_file *file;
	unsigned long ino;

	flush_work(&given->work);
	xa_for_each(&given->files, ino, file)
		file_free(file);
	xa_destroy(&given->files);
	dput(given->folder);
	given->folder = NULL;
}

/* -------- the pages -------- */

/* What is known of the file `ino`, from here on if nothing was. The caller holds the lock. */
static struct given_file *file_get(struct given *given, unsigned long ino)
{
	struct given_file *file = xa_load(&given->files, ino);
	int error;

	if (file)
		return file;
	file = kzalloc(sizeof(*file), GFP_NOFS);
	if (!file)
		return ERR_PTR(-ENOMEM);
	mt_init(&file->pages);
	error = xa_err(xa_store(&given->files, ino, file, GFP_NOFS));
	if (error) {
		kfree(file);
		return ERR_PTR(error);
	}
	return file;
}

/* Forgets a file that there is nothing to know of. The caller holds the lock. */
static void file_done(struct given *given, unsigned long ino, struct given_file *file)
{
	if (file->named || file->holds || !mtree_empty(&file->pages))
		return;
	xa_erase(&given->files, ino);
	file_free(file);
}

/* How many of the pages `first` to `last` are given. The caller holds the lock. */
static u64 pages_given(struct given_file *file, unsigned long first, unsigned long last)
{
	MA_STATE(mas, &file->pages, first, first);
	u64 count = 0;
	void *entry;

	mas_lock(&mas);
	mas_for_each(&mas, entry, last)
		count += min(last, mas.last) - max(first, mas.index) + 1;
	mas_unlock(&mas);
	return count;
}

int given_add(struct given *given, unsigned long ino, unsigned long first, unsigned long last)
{
	struct given_file *file;
	int error = 0;
	u64 more;

	mutex_lock(&given->lock);
	file = file_get(given, ino);
	if (IS_ERR(file)) {
		error = PTR_ERR(file);
		goto unlock;
	}
	more = last - first + 1 - pages_given(file, first, last);
	/* Counted first: a program that asks meanwhile may be told of too little room, never of too much. */
	atomic64_add(more << PAGE_SHIFT, &given->bytes);
	if (more)
		error = mtree_store_range(&file->pages, first, last, xa_mk_value(1), GFP_NOFS);
	if (error)
		atomic64_sub(more << PAGE_SHIFT, &given->bytes);
unlock:
	mutex_unlock(&given->lock);
	return error;
}

bool given_lacking(struct given *given, unsigned long ino, unsigned long *first, unsigned long last,
		   unsigned long *until)
{
	struct given_file *file;
	bool lacks = true;

	*until = last;
	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	if (file) {
		MA_STATE(mas, &file->pages, *first, *first);
		void *entry;

		mas_lock(&mas);
		mas_for_each(&mas, entry, last) {
			if (mas.index > *first) {
				*until = mas.index - 1;
				break;
			}
			if (mas.last >= last) {
				lacks = false;
				break;
			}
			*first = mas.last + 1;
		}
		mas_unlock(&mas);
	}
	mutex_unlock(&given->lock);
	return lacks;
}

u64 given_gone(struct given *given, unsigned long ino, unsigned long first, unsigned long last,
	       bool written)
{
	struct given_file *file;
	u64 count;

	/* Mostly no file has any, and this is called with each write. */
	if (!atomic64_read(&given->bytes))
		return 0;
	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	count = file ? pages_given(file, first, last) : 0;
	if (count) {
		/* The page was written and cannot be refused for the memory this takes. */
		mtree_store_range(&file->pages, first, last, NULL, GFP_NOFS | __GFP_NOFAIL);
		atomic64_sub(count << PAGE_SHIFT, &given->bytes);
		if (written)
			file->writes++;
		file_done(given, ino, file);
	}
	mutex_unlock(&given->lock);
	return count << PAGE_SHIFT;
}

u64 given_writes(struct given *given, unsigned long ino)
{
	struct given_file *file;
	u64 writes;

	if (xa_empty(&given->files))
		return 0;
	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	writes = file ? file->writes : 0;
	mutex_unlock(&given->lock);
	return writes;
}

void given_synced(struct given *given, unsigned long ino, u64 writes)
{
	struct given_file *file;

	if (xa_empty(&given->files))
		return;
	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	if (file) {
		file->synced = max(file->synced, writes);
		if (xa_get_mark(&given->files, ino, UNNEEDED))
			queue_work(system_unbound_wq, &given->work);
	}
	mutex_unlock(&given->lock);
}

/* The name of the file may go, if it has one. The caller holds the lock. */
static void file_unneeded(struct given *given, unsigned long ino, struct given_file *file)
{
	if (!file->named || !mtree_empty(&file->pages))
		return;
	xa_set_mark(&given->files, ino, UNNEEDED);
	queue_work(system_unbound_wq, &given->work);
}

void given_closed(struct given *given, unsigned long ino)
{
	struct given_file *file;

	if (xa_empty(&given->files))
		return;
	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	if (file)
		file_unneeded(given, ino, file);
	mutex_unlock(&given->lock);
}

u64 given_leave(struct given *given, unsigned long ino, bool removed)
{
	struct given_file *file;
	u64 bytes = 0;

	if (xa_empty(&given->files))
		return 0;
	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	if (file && removed) {
		bytes = pages_given(file, 0, ULONG_MAX) << PAGE_SHIFT;
		atomic64_sub(bytes, &given->bytes);
		mtree_destroy(&file->pages);
		mt_init(&file->pages);
		file->synced = file->writes;
	}
	if (file)
		file_unneeded(given, ino, file);
	if (file)
		file_done(given, ino, file);
	mutex_unlock(&given->lock);
	return bytes;
}

/* -------- the names -------- */

/*
 * Finds the folder, and makes it when there is none and `make`. The rules for programs are not asked here,
 * nor for the names in it: no program did this. The caller may write to the ext4 when `make`.
 *
 * Whoever gives a file room asks first whether anything may be added to the ext4 (data_adds()). A name for
 * what the host lets go of is made on a full volume too, as it takes away. Many names share the few blocks
 * they touch, which there are pieces beside the disk for (room.c).
 */
static int folder_get(struct given *given, bool make)
{
	struct dentry *root = given->mnt->mnt_sb->s_root, *folder, *made;
	struct inode *dir = d_inode(root);
	struct qstr name = QSTR(GIVEN_FOLDER);
	int error = 0;

	if (given->folder)
		return 0;
	inode_lock_nested(dir, I_MUTEX_PARENT);
	folder = lookup_noperm(&name, root);
	if (IS_ERR(folder)) {
		inode_unlock(dir);
		return PTR_ERR(folder);
	}
	if (d_is_negative(folder) && make) {
		made = dir->i_op->mkdir(&nop_mnt_idmap, dir, folder, 0700);
		if (IS_ERR(made)) {
			error = PTR_ERR(made);
		} else if (made) {
			dput(folder);
			folder = made;
		}
	}
	inode_unlock(dir);
	if (!error && d_is_negative(folder))
		error = -ENOENT;
	if (!error && !d_is_dir(folder))
		error = -ENOTDIR;
	if (error)
		dput(folder);
	else
		given->folder = folder;
	return error;
}

/* Has the file `ino` have a name in the folder, or none. The caller holds names_lock. */
static int name_change(struct given *given, unsigned long ino, bool named)
{
	const struct cred *was = override_creds(given->creds);
	struct inode *dir, *gone = NULL;
	struct dentry *dentry;
	char number[20];
	struct qstr name = QSTR_LEN(number, snprintf(number, sizeof(number), "%lx", ino));
	int error = mnt_want_write(given->mnt);

	if (error)
		goto revert;
	error = folder_get(given, true);
	if (error)
		goto drop;
	dir = d_inode(given->folder);
	inode_lock_nested(dir, I_MUTEX_PARENT);
	dentry = lookup_noperm(&name, given->folder);
	error = PTR_ERR_OR_ZERO(dentry);
	if (error)
		goto unlock;
	/* A name of a kind that has no contents, which the ext4 has no block for. */
	if (named && d_is_negative(dentry)) {
		error = dir->i_op->mknod(&nop_mnt_idmap, dir, dentry, S_IFIFO, 0);
	} else if (!named && d_is_positive(dentry)) {
		gone = d_inode(dentry);
		ihold(gone);
		inode_lock(gone);
		error = dir->i_op->unlink(dir, dentry);
		inode_unlock(gone);
		if (!error)
			d_delete(dentry);
	}
	dput(dentry);
unlock:
	inode_unlock(dir);
	/* ext4 lets go of it here, where nothing is locked. */
	iput(gone);
drop:
	mnt_drop_write(given->mnt);
revert:
	revert_creds(was);
	return error;
}

int given_hold(struct given *given, unsigned long ino, bool durable)
{
	/* A write that memory waits for may wait for the lock. */
	unsigned int nofs = memalloc_nofs_save();
	struct given_file *file;
	int error;

	mutex_lock(&given->names_lock);
	mutex_lock(&given->lock);
	file = file_get(given, ino);
	error = PTR_ERR_OR_ZERO(file);
	if (!error)
		file->holds++;
	mutex_unlock(&given->lock);
	if (error)
		goto unlock;
	if (!file->named) {
		error = name_change(given, ino, true);
		file->named = !error;
	}
unlock:
	mutex_unlock(&given->names_lock);
	/* Who needs the name of another file, maybe with that file locked, does not wait for this. */
	if (!error && durable && !READ_ONCE(file->durable)) {
		error = hosted_ext4_commit(given->mnt->mnt_sb);
		if (!error)
			WRITE_ONCE(file->durable, true);
	}
	if (error && !IS_ERR(file))
		given_put(given, ino);
	memalloc_nofs_restore(nofs);
	return error;
}

void given_put(struct given *given, unsigned long ino)
{
	struct given_file *file;

	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	file->holds--;
	/* The file was closed meanwhile. */
	if (xa_get_mark(&given->files, ino, UNNEEDED))
		queue_work(system_unbound_wq, &given->work);
	file_done(given, ino, file);
	mutex_unlock(&given->lock);
}

/*
 * Whether the name of the file is not needed any more. What still has to happen first has this work queued
 * again. The caller holds names_lock, so nobody who needs the name begins now: who does adds pages only
 * while it holds the file.
 */
static bool file_let_go(struct given *given, unsigned long ino)
{
	struct given_file *file;
	bool unneeded = false;

	mutex_lock(&given->lock);
	file = xa_load(&given->files, ino);
	if (file && !mtree_empty(&file->pages))
		xa_clear_mark(&given->files, ino, UNNEEDED);
	else if (file)
		unneeded = !file->holds && file->synced == file->writes;
	mutex_unlock(&given->lock);
	return unneeded;
}

static void given_work(struct work_struct *work)
{
	struct given *given = container_of(work, struct given, work);
	unsigned int nofs = memalloc_nofs_save();
	struct given_file *file;
	unsigned long ino;

	mutex_lock(&given->names_lock);
	xa_for_each_marked(&given->files, ino, file, UNNEEDED) {
		if (!file_let_go(given, ino))
			continue;
		/* One that stays is found with nothing to count by the next mount. */
		if (name_change(given, ino, false))
			continue;
		mutex_lock(&given->lock);
		file->named = file->durable = false;
		xa_clear_mark(&given->files, ino, UNNEEDED);
		file_done(given, ino, file);
		mutex_unlock(&given->lock);
		cond_resched();
	}
	mutex_unlock(&given->names_lock);
	memalloc_nofs_restore(nofs);
}

/* -------- a mount -------- */

/* A name of the folder. */
static int name_found(void *of, const char *name, unsigned int length)
{
	struct given *given = of;
	struct given_file *file;
	char number[20];
	unsigned long ino;

	if (length >= sizeof(number))
		return 0;
	memcpy(number, name, length);
	number[length] = 0;
	/* The folder itself and the one it is in are no numbers. */
	if (kstrtoul(number, 16, &ino))
		return 0;
	mutex_lock(&given->lock);
	file = file_get(given, ino);
	if (!IS_ERR(file))
		file->named = file->durable = true;
	mutex_unlock(&given->lock);
	return PTR_ERR_OR_ZERO(file);
}

/* Counts the holes that the host's file of `inode` has under ext4's blocks. */
static int holes_count(struct given *given, struct inode *inode, unsigned long host,
		       const char *contents)
{
	loff_t at = 0, past, end = inode->i_sb->s_maxbytes;
	struct hosted_about about;
	unsigned long open = 0;
	char path[256];
	int length = hosted_data_path(contents, inode->i_ino, path, sizeof(path));
	long error;

	if (length >= sizeof(path))
		return -ENAMETOOLONG;
	error = hosted_host->file_open(host, path, length, HOSTED_READ, &about, &open);
	/* A file that nothing was ever written to has no host file. */
	if (error == -ENOENT)
		open = 0;
	else if (error)
		return error;
	error = 0;
	for (; !error && hosted_ext4_having(inode, &at, end, &past); at = past) {
		while (!error && at < past) {
			unsigned long until = past;
			long from = open ? hosted_host->file_hole(open, at, past - at, &until) : at;

			if (from < 0) {
				error = from;
				break;
			}
			if (from < past)
				error = given_add(given, inode->i_ino, from >> PAGE_SHIFT,
						  (until - 1) >> PAGE_SHIFT);
			at = from < past ? until : past;
			cond_resched();
		}
	}
	if (open)
		hosted_host->file_close(open);
	return error;
}

int given_start(struct given *given, struct vfsmount *mnt, const struct cred *creds,
		unsigned long host, const char *contents)
{
	struct super_block *ext4 = mnt->mnt_sb;
	struct given_file *file;
	unsigned long ino;
	int error;

	given->mnt = mnt;
	given->creds = creds;
	error = folder_get(given, false);
	/* It is made with the first name. */
	if (error)
		return error == -ENOENT ? 0 : error;
	error = hosted_ext4_names(d_inode(given->folder), name_found, given);
	if (error)
		return error;
	xa_for_each(&given->files, ino, file) {
		struct inode *inode = hosted_ext4_file(ext4, ino);

		/* The file was removed, and its name here was not yet. */
		if (IS_ERR(inode) && PTR_ERR(inode) != -ESTALE)
			return PTR_ERR(inode);
		if (!IS_ERR(inode)) {
			error = S_ISREG(inode->i_mode) ? holes_count(given, inode, host, contents) : 0;
			iput(inode);
			if (error)
				return error;
		}
		given_closed(given, ino);
	}
	return 0;
}

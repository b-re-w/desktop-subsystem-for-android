// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The pages of files that programs were given room for (fallocate) and wrote nothing to yet.
 *
 * The host's file of such a page has a hole there and takes no room, as it takes only what is written.
 * So the host says that this room is free, and it would be given to the next program that asks as well.
 * It is counted here from the call that gives it until the page is written or the file lets go of it, and
 * taken off what the host says is free (taken.c).
 *
 * A file's entry is there for as long as the file has such pages, also while nobody has it open, and
 * goes with its inode otherwise. All of it is in memory: a kernel that starts anew has none.
 */

#include <linux/limits.h>
#include <linux/maple_tree.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/mutex.h>
#include <linux/slab.h>

#include "given.h"

struct given_file {
	/* Held while pages are counted and changed. */
	struct mutex lock;
	struct maple_tree pages;
};

void given_begin(struct given *given)
{
	atomic64_set(&given->bytes, 0);
	xa_init(&given->files);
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

	xa_for_each(&given->files, ino, file)
		file_free(file);
	xa_destroy(&given->files);
}

/* How many of the pages `first` to `last` are given room. The caller holds the file's lock. */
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

/* The caller holds the inode's lock, so no other makes the file's entry meanwhile. */
int given_add(struct given *given, unsigned long ino, unsigned long first, unsigned long last)
{
	struct given_file *file = xa_load(&given->files, ino);
	u64 more;
	int error;

	if (!file) {
		file = kzalloc(sizeof(*file), GFP_NOFS);
		if (!file)
			return -ENOMEM;
		mutex_init(&file->lock);
		mt_init(&file->pages);
		error = xa_err(xa_store(&given->files, ino, file, GFP_NOFS));
		if (error) {
			kfree(file);
			return error;
		}
	}
	mutex_lock(&file->lock);
	more = last - first + 1 - pages_given(file, first, last);
	/* Counted first: a program that asks meanwhile may be told of too little room, never of too much. */
	atomic64_add(more << PAGE_SHIFT, &given->bytes);
	error = more ? mtree_store_range(&file->pages, first, last, xa_mk_value(1), GFP_NOFS) : 0;
	if (error)
		atomic64_sub(more << PAGE_SHIFT, &given->bytes);
	mutex_unlock(&file->lock);
	return error;
}

void given_gone(struct given *given, unsigned long ino, unsigned long first, unsigned long last)
{
	struct given_file *file;
	u64 count;

	/* Mostly no file has any, and this is called with each write. */
	if (!atomic64_read(&given->bytes))
		return;
	file = xa_load(&given->files, ino);
	if (!file)
		return;
	mutex_lock(&file->lock);
	count = pages_given(file, first, last);
	if (count) {
		/* The page was written and cannot be refused for the memory this takes. */
		mtree_store_range(&file->pages, first, last, NULL, GFP_NOFS | __GFP_NOFAIL);
		atomic64_sub(count << PAGE_SHIFT, &given->bytes);
	}
	mutex_unlock(&file->lock);
}

void given_leave(struct given *given, unsigned long ino, bool removed)
{
	struct given_file *file = xa_load(&given->files, ino);

	if (!file)
		return;
	if (!removed && !mtree_empty(&file->pages))
		return;
	atomic64_sub(pages_given(file, 0, ULONG_MAX) << PAGE_SHIFT, &given->bytes);
	xa_erase(&given->files, ino);
	file_free(file);
}

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What the parts of the file system of a host's folder share.
 */
#ifndef _HOSTED_FOLDER_H
#define _HOSTED_FOLDER_H

#include <linux/fs.h>
#include <linux/mutex.h>
#include <linux/xarray.h>

#include "records.h"

struct folder_inode {
	struct inode inode;
	/*
	 * The pieces of the file that the host shows, by their number in the file (pages.c).
	 * Whoever adds one has the mapping's invalidate lock shared, and `showing`; whoever
	 * takes one away has the invalidate lock alone.
	 */
	struct xarray pieces;
	struct mutex showing;
	/* Some piece was shown to be written. */
	bool written;
	/* The guest has a record of the file, as it was read or written last (records.c). */
	bool recorded;
	/* The host lets nobody write the file. */
	bool read_only;
	struct record record;
};

static inline struct folder_inode *folder_inode(struct inode *inode)
{
	return container_of(inode, struct folder_inode, inode);
}

/* Whether the folder that has the file was taken away (folder.c). */
bool folder_is_gone(struct inode *inode);

/* Asks the host what an open file is now (folder.c). */
int folder_refresh(struct file *file);

extern const struct address_space_operations folder_pages_operations;

int folder_mmap(struct file *file, struct vm_area_struct *vma);

/*
 * Takes the file's pages from every process and has the host let go of them: they come back
 * as the file is then, when they are next used. The caller has the mapping's invalidate lock
 * alone. With `wait` it waits for whoever still holds a page, and fails with -EINTR when the
 * task is to end first; without, such a piece stays as it is.
 */
int folder_let_go(struct inode *inode, bool wait);

/* The same for an inode that ends, however long it takes. */
void folder_let_go_at_end(struct inode *inode);

#endif

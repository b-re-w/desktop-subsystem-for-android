/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Files of the host whose own pages programs have in their memory (pages.c).
 */
#ifndef _HOSTED_SHOWN_H
#define _HOSTED_SHOWN_H

#include <linux/fs.h>
#include <linux/mm_types.h>
#include <linux/mutex.h>
#include <linux/xarray.h>

/* What the file system of such a file knows of it. */
struct shown_operations {
	/*
	 * No program of the host's changes the file, so it may be shown on when no program of the guest has it mapped
	 * any more, for the next one that does (pages.c). Called once it is not after that, and is NULL for a file
	 * that does not stay.
	 */
	void (*stayed)(struct inode *inode);
	/* The host's number for the open file, or an error. */
	long (*open)(struct file *file);
	/* Whether nobody is to have a page of the file any more. Or NULL. */
	bool (*is_gone)(struct inode *inode);
	/* Learns the length of the file from the host, for a file that others may make longer. Or NULL. */
	int (*refresh)(struct file *file);
	/*
	 * A program is about to write to the file in its memory. `begin` is called with a pagefault of the
	 * file system started and no other lock of the file's. `room` is called once for a piece that is shown,
	 * with the mapping's invalidate lock shared and `showing`, and is to see to it that the host's disk has
	 * room for the PIECE_PAGES pages from `first` on. Both are NULL or neither.
	 */
	int (*begin)(struct file *file);
	int (*room)(struct file *file, pgoff_t first);
};

struct shown_file {
	const struct shown_operations *ops;
	/*
	 * The pieces of the file that the host shows, by their number in the file. Whoever adds one has the
	 * mapping's invalidate lock shared, and `showing`; whoever takes one away has the invalidate lock
	 * alone. Whoever writes to the host's file in another way than through these pages has `showing` too,
	 * where `room` is not NULL: what `room` does is not to go over it.
	 */
	struct xarray pieces;
	struct mutex showing;
	/* Some piece was shown to be written. */
	bool written;
	/*
	 * The file grew since the first of the pieces was shown, or some of them is to be written. Whoever has the file
	 * grow says so with the invalidate lock alone.
	 */
	bool mixed;
	/* How many pieces are shown. */
	unsigned int count;
};

/* Once for the memory of an inode, and for each inode that is in it. */
void shown_once(struct shown_file *shown);
void shown_begin(struct shown_file *shown, const struct shown_operations *ops);

/* What a file has whose pages are never in the kernel's cache. */
extern const struct address_space_operations shown_pages_operations;

int shown_mmap(struct shown_file *shown, struct vm_area_struct *vma);

/*
 * Takes the file's pages from every process and has the host let go of them: they come back
 * as the file is then, when they are next used. The caller has the mapping's invalidate lock
 * alone. With `wait` it waits for whoever still holds a page, and fails with -EINTR when the
 * task is to end first; without, such a piece stays as it is.
 */
int shown_let_go(struct shown_file *shown, struct address_space *mapping, bool wait);

/* How often the host was asked to show a piece of such a file. */
unsigned long shown_pieces_asked(void);
/* How many pieces are shown of the files that stay. */
unsigned int shown_pieces_stay(void);

/* The same for an inode that ends, however long it takes. */
void shown_let_go_at_end(struct shown_file *shown, struct address_space *mapping);

#endif

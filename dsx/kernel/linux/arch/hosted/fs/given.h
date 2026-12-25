/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The pages of files that ext4 has blocks for and the host has no room for yet (given.c).
 */
#ifndef _HOSTED_GIVEN_H
#define _HOSTED_GIVEN_H

#include <linux/atomic.h>
#include <linux/mutex.h>
#include <linux/types.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>

struct cred;
struct dentry;
struct super_block;
struct vfsmount;

/* The folder in the root of the ext4 with the names of the files that may have such pages. */
#define GIVEN_FOLDER	".dsx-given"

struct given {
	/* What all of them come to. The host still says that this much is free. */
	atomic64_t bytes;
	/* Held while the pages of a file are counted and changed. Nothing else is taken under it. */
	struct mutex lock;
	/* The files with such pages or a name in the folder, by their number. */
	struct xarray files;
	/* Held while a name is added to the folder or taken away. */
	struct mutex names_lock;
	struct dentry *folder;
	/* A mount of the ext4, and as whom the folder is written. */
	struct vfsmount *mnt;
	const struct cred *creds;
	/* Takes away the names that are no longer needed. */
	struct work_struct work;
};

void given_begin(struct given *given);
void given_end(struct given *given);
/*
 * Counts what files were given before this mount: the host is asked for the holes of the files that are
 * named in the folder, whose contents are under `contents` in its folder `host`, and of no others.
 */
int given_start(struct given *given, struct vfsmount *mnt, const struct cred *creds,
		unsigned long host, const char *contents);

/*
 * The file `ino` has its name in the folder until given_put(), and for as long after as it has pages that
 * are given. A crash that leaves ext4 with blocks that it is given from here on leaves the name too. With
 * `durable` the name is on ext4's disk when this returns: what the host is told next is not undone by a
 * crash, and what ext4 is told is. That waits for ext4's journal, so no lock of a file is held then.
 */
int given_hold(struct given *given, unsigned long ino, bool durable);
void given_put(struct given *given, unsigned long ino);

/* The pages `first` to `last` of the file `ino`, which is held, are given; those that are already, once. */
int given_add(struct given *given, unsigned long ino, unsigned long first, unsigned long last);
/* Finds the first run from page `first` to `last` that is not given, and says whether there is one. */
bool given_lacking(struct given *given, unsigned long ino, unsigned long *first, unsigned long last,
		   unsigned long *until);
/*
 * They have the host's room now, when they were `written`, or the file let go of them. Those that were not
 * given are left out. Returns how many bytes the others come to.
 */
u64 given_gone(struct given *given, unsigned long ino, unsigned long first, unsigned long last,
		bool written);

/* How often given pages of the file were written, for given_synced() once the host's disk has them. */
u64 given_writes(struct given *given, unsigned long ino);
void given_synced(struct given *given, unsigned long ino, u64 writes);
/* Nobody has the file open: its name goes when it has no such pages any more. */
void given_closed(struct given *given, unsigned long ino);
/* The file's inode goes, and with `removed` the file. Returns what it had that was given then, in bytes. */
u64 given_leave(struct given *given, unsigned long ino, bool removed);

#endif

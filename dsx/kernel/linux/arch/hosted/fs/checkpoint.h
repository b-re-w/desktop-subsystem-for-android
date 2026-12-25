/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What the host's files of /data were as a checkpoint of its ext4 began (checkpoint.c).
 */
#ifndef _HOSTED_CHECKPOINT_H
#define _HOSTED_CHECKPOINT_H

#include <linux/kernel.h>
#include <linux/types.h>
#include <linux/xattr.h>

struct checkpoint;
struct cred;
struct super_block;
struct vfsmount;

/* Which checkpoint an ext4 is after, on its root: an attribute nobody else may use. */
#define CHECKPOINT_MARK	XATTR_TRUSTED_PREFIX "dsx.checkpoint"

/* The path of the host file of the inode number `ino` under `contents`, in `room`. Returns its length. */
static inline int hosted_data_path(const char *contents, unsigned long ino, char *room, size_t size)
{
	return snprintf(room, size, "%s/%lx/%lx", contents, ino >> 12, ino);
}

/* Whose files these are: all of it stays until checkpoint_end(). */
struct checkpoint_of {
	/* The ext4, a mount of it, and as whom its root is written. */
	struct super_block *ext4;
	struct vfsmount *mnt;
	const struct cred *creds;
	/* The host's folder, and the path in it that the files are under. */
	unsigned long folder;
	const char *contents;
	/* Takes room of the host's volume for `length` bytes: 0, or -ENOSPC when it has none. */
	int (*take)(void *data, u64 length);
	void *data;
};

/* Returns NULL when dm-bow is not under the ext4, so that it has no checkpoint, or an error. */
struct checkpoint *checkpoint_begin(const struct checkpoint_of *of);
void checkpoint_end(struct checkpoint *now);

/*
 * Whether a checkpoint lasts: 1, or 0 for none, or an error when one does and what was cannot be
 * kept, so that nothing may change. The first that asks after dm-bow began has it begin here, which
 * waits for the host's disk and for ext4's journal. So not with a lock held that who only reads a file
 * takes, or one of an inode of the ext4.
 */
int checkpoint_lasts(struct checkpoint *now);

/*
 * dm-bow began, and the checkpoint has yet to begin here. Those below say it, and did nothing. Their caller
 * lets go of the file, asks checkpoint_lasts(), and does all of it again.
 */
#define CHECKPOINT_FIRST (-ESTALE)

/* As checkpoint_lasts(), but it waits for nothing: it says CHECKPOINT_FIRST. */
int checkpoint_look(struct checkpoint *now);

/*
 * The `length` bytes from `pos` of the host's file `open`, of the inode number `ino`, are about to
 * change. What they were as the checkpoint began is on the host's disk when it returns 0. On an
 * error they are to stay as they are.
 */
int checkpoint_keep(struct checkpoint *now, unsigned long ino, unsigned long open, loff_t pos,
		    loff_t length);
/*
 * As checkpoint_keep(), but it need not be on the host's disk yet: the next checkpoint_keep() has it
 * there, all at once. `given` says that the room for it was taken before.
 */
int checkpoint_gather(struct checkpoint *now, unsigned long ino, unsigned long open, loff_t pos,
		      loff_t length, bool given);
/* Takes the room that keeping the page at `pos` of the number `ino` needs, when it is not kept yet. */
int checkpoint_take(struct checkpoint *now, unsigned long ino, loff_t pos);

/* The number `ino` was given to a file just now: a checkpoint lasts, and as it began there was none. */
void checkpoint_made(struct checkpoint *now, unsigned long ino);
/*
 * Whether the end of the host's file of `ino`, or all of it, may go: nothing would need it again. Not while
 * a checkpoint has yet to begin.
 */
bool checkpoint_may_cut(struct checkpoint *now, unsigned long ino);

/* The changes stay: what was kept is given back to the host. -EBUSY while dm-bow could go back. */
int checkpoint_commit(struct checkpoint *now);

/*
 * Has the host's files be what the ext4 `ext4` says they are: when it went back to what it was as a
 * checkpoint began, so do they. Nothing of the host's files is looked at or changed before. Returns 0,
 * or an error, and then it is to be called again before any use of the files.
 */
int checkpoint_settle(struct super_block *ext4, unsigned long folder, const char *contents);

#endif

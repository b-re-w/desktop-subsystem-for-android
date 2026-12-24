/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The room that a disk's file has on the host's volume, when the volume may be full (room.c).
 */
#ifndef _HOSTED_ROOM_H
#define _HOSTED_ROOM_H

#include <linux/types.h>

struct block_device;
struct room;

/*
 * Looks after the room of the disk `name`, whose file `path` (a folder, a '/' and the file's path
 * in it) the host has open as `open`. Returns an error pointer when it cannot.
 */
struct room *room_start(const char *name, const char *path, unsigned long open);
void room_end(struct room *room);

/* The room of the disk that `bdev` is or is a part of: NULL for a disk whose room is not looked after. */
#ifdef CONFIG_HOSTED_DISK
struct room *hosted_disk_room(struct block_device *bdev);
#else
static inline struct room *hosted_disk_room(struct block_device *bdev)
{
	return NULL;
}
#endif

/* The disk is read and written between these: no piece of it moves then. */
void room_use_begin(struct room *room);
void room_use_end(struct room *room);
/*
 * Where the `length` bytes from byte `at` of the disk are: in which open file, and from which byte.
 * Returns how many of them follow each other there.
 */
unsigned long room_find(struct room *room, u64 at, unsigned long length, unsigned long *open,
			u64 *from);
/* What the host's file has as zeros now is zeros in the pieces beside it too. */
int room_clear(struct room *room, u64 at, u64 length);
/* What was written to pieces beside the disk is on the host's disk when it returns. */
int room_sync(struct room *room);

/*
 * Has the `length` bytes from byte `at` of a disk of `end` bytes have room, there or beside it, also
 * those that are known to have it when asked to look `again`. Not between room_use_begin() and
 * room_use_end().
 */
int room_have(struct room *room, u64 at, u64 length, u64 end, bool again);
/* The `length` bytes from byte `at` of the disk have no room on the host any more. */
void room_gone(struct room *room, u64 at, u64 length);

/*
 * Whether something may be added to a file system on the disk: 0, or -ENOSPC while the volume has no
 * room to set aside. It costs nothing until the volume was full once.
 */
int room_to_add(struct room *room);

#endif

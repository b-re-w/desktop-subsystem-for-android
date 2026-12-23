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

/* A write to the disk's file is made between these: nothing else fills the file's holes then. */
void room_write_begin(struct room *room);
void room_write_end(struct room *room);
/* The `length` bytes from byte `at` of the disk have no room on the host any more. */
void room_gone(struct room *room, u64 at, u64 length);

/*
 * A write that found the volume full waits with room_wait() until it may find room, and is then made
 * again. `freed` is what room_freed() gave before the write was tried.
 */
unsigned int room_freed(struct room *room);
void room_wait(struct room *room, unsigned int freed);
/* The volume may have room again. */
void room_again(struct room *room);

/*
 * Whether something may be added to a file system on the disk: 0, or -ENOSPC while the volume has no
 * room to set aside. It costs nothing until the volume was full once.
 */
int room_to_add(struct room *room);

#endif

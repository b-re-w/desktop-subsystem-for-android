// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * An ext4 on a file of the host, when the host's volume is full.
 *
 * The file of a writable disk has holes: it takes room on the host's volume only for what was
 * written. So a write to a part that never held anything needs room, and the volume may have none
 * by then. An ext4 is not made for that. It says that there is no room before it begins with
 * something, from its own count of blocks; what it has begun with goes to its journal, and then to
 * its place on the disk, and an error there ends the file system. Here such a write does not fail:
 *
 *  - The journal's own blocks have room from when the ext4 is mounted.
 *  - A block has room before the journal takes a change of it, 64 KiB at a time, which is what a
 *    host gives out at once. So what is in the journal can be written to its place, also by the next
 *    kernel, which finds the journal after a crash.
 *  - When the volume has no room for that, there is some set aside in a file of its own beside the
 *    disk's: as much of it is given up as is needed.
 *  - From then on nothing is added to the file system: who asks for it is told that there is no room
 *    (room_to_add()), before the ext4 is asked. What takes away goes on, for it changes blocks that
 *    have their room. When the room can be set aside again, things are added again.
 *  - Another program of the host may take what was given up at just that moment. A write to a place
 *    that has no room even so waits, with what it writes in the journal, until there is.
 *
 * Room set aside is for what is under way as the volume becomes full, which nobody can refuse any
 * more: each call that adds something touches a few blocks that never held anything (of a folder, of
 * inodes, of a file's places and attributes, of quotas), and as many calls run as there are threads
 * in them. 64 pieces are enough for that, and more than that waits as above.
 */

#define pr_fmt(fmt) "hosted_disk: " fmt

#include <linux/blkdev.h>
#include <linux/buffer_head.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/jbd2.h>
#include <linux/list.h>
#include <linux/mutex.h>
#include <linux/rwsem.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/wait.h>
#include <linux/xarray.h>

#include <asm/host.h>

#include "room.h"

/* What a host gives room for at once, at most. */
#define PIECE		SZ_64K
/* What is set aside, and how much of it is given up at a time. */
#define SPARE		(64 * PIECE)
#define SPARE_STEP	(4 * PIECE)

/* A part of a journal that has no room yet. */
struct owed {
	struct list_head node;
	u64 at, length;
};

struct room {
	const char *name;
	/* The host's open file of the disk. */
	unsigned long open;
	/* Held to read by who writes to the file, and to write by who fills its holes. */
	struct rw_semaphore lock;
	/* The pieces that are known to have room: a bit for each. */
	struct xarray kept;
	/* Holds what follows still. */
	struct mutex spare_lock;
	/* The host's open file of what is set aside, 0 for none, and how long that is. */
	unsigned long spare;
	u64 spare_size;
	struct list_head owed;
	/* Some of what was set aside is given up, or a journal has not all its room. */
	bool tight;
	/* Counts the times when the volume may have had room again, and who waits for one. */
	atomic_t freed;
	wait_queue_head_t again;
};

/* -------- which pieces have room -------- */

static bool room_has(struct room *room, u64 at)
{
	u64 piece = at / PIECE;
	void *entry = xa_load(&room->kept, piece / BITS_PER_XA_VALUE);

	return entry && xa_to_value(entry) & BIT(piece % BITS_PER_XA_VALUE);
}

static void room_has_now(struct room *room, u64 at)
{
	u64 piece = at / PIECE;
	unsigned long index = piece / BITS_PER_XA_VALUE, bits = 0;
	void *entry;

	xa_lock(&room->kept);
	entry = xa_load(&room->kept, index);
	if (entry)
		bits = xa_to_value(entry);
	/* When there is no memory for it the host is asked again the next time. */
	__xa_store(&room->kept, index, xa_mk_value(bits | BIT(piece % BITS_PER_XA_VALUE)),
		   GFP_NOWAIT | __GFP_NOWARN);
	xa_unlock(&room->kept);
}

void room_gone(struct room *room, u64 at, u64 length)
{
	unsigned long index, first, last;
	void *entry;

	if (!length)
		return;
	first = at / PIECE;
	last = (at + length - 1) / PIECE;
	xa_lock(&room->kept);
	xa_for_each_range(&room->kept, index, entry, first / BITS_PER_XA_VALUE,
			  last / BITS_PER_XA_VALUE) {
		unsigned long base = index * BITS_PER_XA_VALUE;
		unsigned long low = first > base ? first - base : 0;
		unsigned long high = min(last - base, BITS_PER_XA_VALUE - 1UL);
		unsigned long bits = xa_to_value(entry) & ~GENMASK(high, low);

		/* What replaces an entry needs no memory. */
		__xa_store(&room->kept, index, bits ? xa_mk_value(bits) : NULL, GFP_NOWAIT);
	}
	xa_unlock(&room->kept);
}

/* -------- having it -------- */

void room_write_begin(struct room *room)
{
	down_read(&room->lock);
}

void room_write_end(struct room *room)
{
	up_read(&room->lock);
}

/* Has the host keep room for the `length` bytes from byte `at`: 0, -ENOSPC or another error. */
static int room_fill(struct room *room, u64 at, u64 length)
{
	u64 end = at + length;

	while (at < end) {
		/* Who writes meanwhile waits no longer than this takes. */
		u64 next = min(end, round_down(at, (u64)SZ_1M) + SZ_1M);
		long error;

		down_write(&room->lock);
		error = hosted_host->file_fill(room->open, at, next - at);
		up_write(&room->lock);
		if (error)
			return error == -EDQUOT ? -ENOSPC : error;
		at = next;
	}
	return 0;
}

/* Gives up some of what is set aside. Returns whether there was any. */
static bool room_spend(struct room *room)
{
	bool spent = false;
	u64 size;

	mutex_lock(&room->spare_lock);
	WRITE_ONCE(room->tight, true);
	if (room->spare_size) {
		size = room->spare_size - min_t(u64, room->spare_size, SPARE_STEP);
		if (!hosted_host->file_resize(room->spare, size)) {
			room->spare_size = size;
			spent = true;
		}
	}
	mutex_unlock(&room->spare_lock);
	return spent;
}

/* Sets aside what is to be, and gives a journal the room it has not. The caller holds spare_lock. */
static int room_set_aside(struct room *room)
{
	struct owed *owed, *next;
	long error;

	list_for_each_entry_safe(owed, next, &room->owed, node) {
		error = room_fill(room, owed->at, owed->length);
		if (error)
			return error;
		list_del(&owed->node);
		kfree(owed);
	}
	if (room->spare && room->spare_size < SPARE) {
		error = hosted_host->file_reserve(room->spare, 0, SPARE);
		if (error)
			return error == -EDQUOT ? -ENOSPC : error;
		room->spare_size = SPARE;
	}
	WRITE_ONCE(room->tight, false);
	return 0;
}

int room_to_add(struct room *room)
{
	int error;

	if (likely(!READ_ONCE(room->tight)))
		return 0;
	mutex_lock(&room->spare_lock);
	error = READ_ONCE(room->tight) ? room_set_aside(room) : 0;
	mutex_unlock(&room->spare_lock);
	if (!error)
		room_again(room);
	return error;
}

unsigned int room_freed(struct room *room)
{
	return atomic_read_acquire(&room->freed);
}

void room_again(struct room *room)
{
	atomic_inc_return(&room->freed);
	wake_up_all(&room->again);
}

void room_wait(struct room *room, unsigned int freed)
{
	if (room_spend(room))
		return;
	pr_err_ratelimited("%s: the host's volume is full: what is written waits until it has room\n",
			   room->name);
	wait_event(room->again, room_freed(room) != freed);
}

#ifdef CONFIG_EXT4_FS

/* -------- what an ext4 changes (--wrap in the Makefile) -------- */

/* The byte of the whole disk where block `block`, of `size` bytes, of its part `bdev` begins. */
static u64 disk_byte(struct block_device *bdev, u64 block, unsigned int size)
{
	return ((u64)bdev->bd_start_sect << SECTOR_SHIFT) + block * size;
}

/* The block `bh` is about to be changed, and the journal to have the change. */
static void room_keep(struct buffer_head *bh)
{
	struct room *room = hosted_disk_room(bh->b_bdev);
	u64 at, end;
	int error;

	if (!room)
		return;
	at = round_down(disk_byte(bh->b_bdev, bh->b_blocknr, bh->b_size), (u64)PIECE);
	if (likely(room_has(room, at)))
		return;
	end = min_t(u64, at + PIECE, bdev_nr_bytes(bdev_whole(bh->b_bdev)));
	do {
		error = room_fill(room, at, end - at);
	} while (error == -ENOSPC && room_spend(room));
	if (!error)
		room_has_now(room, at);
	else
		pr_err_ratelimited("%s: no room yet for byte %llu, which the journal keeps: %d\n",
				   room->name, at, error);
}

int __real_jbd2_journal_get_write_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_write_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_write_access(handle_t *handle, struct buffer_head *bh)
{
	room_keep(bh);
	return __real_jbd2_journal_get_write_access(handle, bh);
}

int __real_jbd2_journal_get_create_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_create_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_create_access(handle_t *handle, struct buffer_head *bh)
{
	room_keep(bh);
	return __real_jbd2_journal_get_create_access(handle, bh);
}

/* A part of a journal on the disk: it has room now, or as soon as the volume has. */
static void room_journal_part(struct room *room, u64 at, u64 length)
{
	int error = room_fill(room, at, length);
	struct owed *owed;

	if (!error)
		return;
	pr_err("%s: %llu bytes of a journal at byte %llu have no room on the host's volume: %d\n",
	       room->name, length, at, error);
	mutex_lock(&room->spare_lock);
	WRITE_ONCE(room->tight, true);
	list_for_each_entry(owed, &room->owed, node)
		if (owed->at == at)
			goto known;
	owed = kmalloc(sizeof(*owed), GFP_KERNEL | __GFP_NOFAIL);
	owed->at = at;
	owed->length = length;
	list_add_tail(&owed->node, &room->owed);
known:
	mutex_unlock(&room->spare_lock);
}

int __real_jbd2_journal_load(journal_t *journal);
int __wrap_jbd2_journal_load(journal_t *journal);
int __wrap_jbd2_journal_load(journal_t *journal)
{
	struct room *room = hosted_disk_room(journal->j_dev);
	int error = __real_jbd2_journal_load(journal);
	unsigned long long first = 0, place;
	unsigned long number, count = 0;

	if (error || !room)
		return error;
	/* The blocks that follow each other on the disk are given room together. */
	for (number = 0; number < journal->j_total_len; number++) {
		error = jbd2_journal_bmap(journal, number, &place);
		if (error)
			return error;
		if (count && place == first + count) {
			count++;
			continue;
		}
		if (count)
			room_journal_part(room, disk_byte(journal->j_dev, first,
							  journal->j_blocksize),
					  (u64)count * journal->j_blocksize);
		first = place;
		count = 1;
	}
	if (count)
		room_journal_part(room, disk_byte(journal->j_dev, first, journal->j_blocksize),
				  (u64)count * journal->j_blocksize);
	return 0;
}

#endif

/* -------- the disk's -------- */

/* Opens the file beside the disk's that holds what is set aside, and makes it when there is none. */
static int __init room_open_spare(struct room *room, const char *path)
{
	char *spare = kasprintf(GFP_KERNEL, "%s.spare", path);
	struct hosted_about about;
	const char *inside;
	long folder, answer;

	if (!spare)
		return -ENOMEM;
	inside = strchr(spare, '/');
	folder = inside ? hosted_host->folder_find(spare, inside - spare) : -EINVAL;
	answer = folder;
	if (folder < 0)
		goto free;
	answer = hosted_host->file_make(folder, inside, strlen(inside), HOSTED_FILE, &about);
	if (answer && answer != -EEXIST)
		goto free;
	answer = hosted_host->file_open(folder, inside, strlen(inside), HOSTED_READ | HOSTED_WRITE,
					&about, &room->spare);
	if (!answer)
		room->spare_size = min_t(u64, about.size, SPARE);
free:
	kfree(spare);
	return answer;
}

struct room * __init room_start(const char *name, const char *path, unsigned long open)
{
	struct room *room = kzalloc(sizeof(*room), GFP_KERNEL);
	int error;

	if (!room)
		return ERR_PTR(-ENOMEM);
	room->name = name;
	room->open = open;
	init_rwsem(&room->lock);
	xa_init(&room->kept);
	mutex_init(&room->spare_lock);
	INIT_LIST_HEAD(&room->owed);
	init_waitqueue_head(&room->again);
	mutex_lock(&room->spare_lock);
	error = room_open_spare(room, path);
	if (!error)
		error = room_set_aside(room);
	/* On a full volume that is so: what is added waits for room, and what is there is used. */
	if (error) {
		pr_err("%s: no room is set aside on the host's volume: %d\n", name, error);
		room->tight = true;
	}
	mutex_unlock(&room->spare_lock);
	return room;
}

void room_end(struct room *room)
{
	if (!room)
		return;
	if (room->spare)
		hosted_host->file_close(room->spare);
	xa_destroy(&room->kept);
	kfree(room);
}

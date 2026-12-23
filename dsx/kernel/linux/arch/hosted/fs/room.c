// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * An ext4 on a file of the host, when the host's volume is full.
 *
 * The file of a writable disk has holes: it takes room on the host's volume only for what was
 * written. So a write to a part that never held anything needs room, and the volume may have none
 * by then. An ext4 is not made for that. It says that there is no room before it begins with
 * something, from its own count of blocks; what it has begun with goes to its journal, and then to
 * its place on the disk, and an error there ends the file system. So here no such write needs room
 * that may not be there:
 *
 *  - The journal's own blocks have room from when the ext4 is mounted.
 *  - A block has room before the journal takes a change of it, 64 KiB at a time, which is what a
 *    host gives out at once. So what is in the journal can be written to its place, also by the next
 *    kernel, which finds the journal after a crash.
 *  - When the volume has no room for that, the piece moves to a file of its own beside the disk's,
 *    which has its room from the start, and is read and written there. No other program of the host
 *    can take that room, and nobody waits for any. The first page of the file says which pieces it
 *    holds, so the next kernel finds them.
 *  - From then on nothing is added to the file system: who asks for it is told that there is no room
 *    (room_to_add()), before the ext4 is asked. What takes away goes on, for it changes blocks that
 *    have their room. When the volume has room again, the pieces go back to their places, and things
 *    are added again.
 *
 * The pieces beside the disk are for what is under way as the volume becomes full, which nobody can
 * refuse any more. Each call that adds something touches a few blocks in pieces that never held
 * anything (of a folder, of inodes, of a file's places and attributes, of quotas), and those of
 * calls at the same time are mostly the same pieces. 256 are enough for more than thirty such calls
 * that have none in common. A write that finds neither room nor a free piece is told that there is
 * no room, as any disk of a full volume says: the ext4 stops then, with its journal whole.
 */

#define pr_fmt(fmt) "hosted_disk: " fmt

#include <linux/blkdev.h>
#include <linux/buffer_head.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/jbd2.h>
#include <linux/mutex.h>
#include <linux/rwsem.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/xarray.h>

#include <asm/host.h>

#include "room.h"

/* What a host gives room for at once, at most. */
#define PIECE		SZ_64K
/* How many pieces the file beside the disk's has room for, and how long that makes it. */
#define PLACES		256
#define SPARE		((u64)(PLACES + 1) * PIECE)

/*
 * The first page of that file, which nothing but this kernel's own number at its start makes one.
 * The file has all its room when it is written. A change of one place is within one sector of the
 * host's disk, so it is on the disk as a whole or not at all.
 */
#define SPARE_MAGIC	0x6563617073787364ULL	/* "dsxspace" */
struct spare_head {
	u64 magic;
	/* The number of the piece that is at each place, and one more: 0 for none. */
	u64 piece[PLACES];
};

struct room {
	const char *name;
	/* The disk's file, as the kernel's command line names it. */
	const char *path;
	/* The host's open file of the disk. */
	unsigned long open;
	/*
	 * Held to read by who reads and writes the disk, and to write by who fills holes of its file
	 * or moves a piece.
	 */
	struct rw_semaphore lock;
	/* The pieces that are known to have room: a bit for each. */
	struct xarray kept;
	/* Held by who changes what follows, before `lock`. */
	struct mutex spare_lock;
	/* The host's open file beside the disk's, 0 for none, and whether it has its room. */
	unsigned long spare;
	bool ready;
	/* What its first page says, and how many pieces are there. Changed with `lock` as well. */
	struct spare_head *head;
	unsigned int used;
	/* A page to move a piece with. */
	void *page;
	/* Some pieces are beside the disk, or there is no room for them there. */
	bool tight;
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

void room_use_begin(struct room *room)
{
	down_read(&room->lock);
}

void room_use_end(struct room *room)
{
	up_read(&room->lock);
}

/* The place beside the disk where `piece` is, or -1. */
static int place_of(struct room *room, u64 piece)
{
	int place;

	for (place = 0; place < PLACES; place++)
		if (room->head->piece[place] == piece + 1)
			return place;
	return -1;
}

static u64 place_at(int place)
{
	return (u64)(place + 1) * PIECE;
}

unsigned long room_find(struct room *room, u64 at, unsigned long length, unsigned long *open,
			u64 *from)
{
	int place;

	*open = room->open;
	*from = at;
	if (likely(!room->used))
		return length;
	place = place_of(room, at / PIECE);
	if (place >= 0) {
		*open = room->spare;
		*from = place_at(place) + at % PIECE;
	}
	return min_t(u64, length, PIECE - at % PIECE);
}

int room_clear(struct room *room, u64 at, u64 length)
{
	u64 end = at + length;

	if (likely(!room->used))
		return 0;
	for (; at < end; at += PAGE_SIZE) {
		int place = place_of(room, at / PIECE);
		long done;

		if (place < 0) {
			at = round_down(at, (u64)PIECE) + PIECE - PAGE_SIZE;
			continue;
		}
		done = hosted_host->file_write(room->spare, place_at(place) + at % PIECE,
					       page_address(ZERO_PAGE(0)), PAGE_SIZE);
		if (done != PAGE_SIZE)
			return done < 0 ? done : -EIO;
	}
	return 0;
}

int room_sync(struct room *room)
{
	return READ_ONCE(room->used) ? hosted_host->file_sync(room->spare) : 0;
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

/* Copies the `length` bytes, whole pages, of one open file to another. Past its end one is zeros. */
static int room_copy(struct room *room, unsigned long from, u64 from_at, unsigned long to, u64 to_at,
		     u64 length)
{
	u64 done;

	for (done = 0; done < length; done += PAGE_SIZE) {
		long some = hosted_host->file_read(from, from_at + done, room->page, PAGE_SIZE);

		if (some < 0)
			return some;
		memset(room->page + some, 0, PAGE_SIZE - some);
		some = hosted_host->file_write(to, to_at + done, room->page, PAGE_SIZE);
		if (some != PAGE_SIZE)
			return some < 0 ? some : -EIO;
	}
	return 0;
}

/* Writes the first page of the file beside the disk's, for good. */
static int room_say(struct room *room)
{
	long done = hosted_host->file_write(room->spare, 0, (void *)room->head, PAGE_SIZE);

	if (done != PAGE_SIZE)
		return done < 0 ? done : -EIO;
	return hosted_host->file_sync(room->spare);
}

/* Moves `piece` beside the disk. The caller holds spare_lock. */
static int room_move(struct room *room, u64 piece)
{
	int place, error;

	WRITE_ONCE(room->tight, true);
	if (!room->ready)
		return -ENOSPC;
	for (place = 0; place < PLACES; place++)
		if (!room->head->piece[place])
			break;
	if (place == PLACES)
		return -ENOSPC;
	down_write(&room->lock);
	error = room_copy(room, room->open, piece * PIECE, room->spare, place_at(place), PIECE);
	/* What it holds is on the host's disk before the page that says that it is there. */
	if (!error)
		error = hosted_host->file_sync(room->spare);
	if (!error) {
		room->head->piece[place] = piece + 1;
		error = room_say(room);
		if (error)
			room->head->piece[place] = 0;
		else
			WRITE_ONCE(room->used, room->used + 1);
	}
	up_write(&room->lock);
	if (!error)
		pr_warn_ratelimited("%s: the host's volume is full: what is under way is kept beside it\n",
				    room->name);
	return error;
}

int room_have(struct room *room, u64 at, u64 length, u64 end, bool again)
{
	u64 piece, last = (at + length - 1) / PIECE;

	for (piece = at / PIECE; piece <= last; piece++) {
		u64 from = piece * PIECE;
		int error = 0;

		if (!again && likely(room_has(room, from)))
			continue;
		mutex_lock(&room->spare_lock);
		if (place_of(room, piece) < 0) {
			error = room_fill(room, from, min_t(u64, PIECE, end - from));
			if (error == -ENOSPC)
				error = room_move(room, piece);
		}
		mutex_unlock(&room->spare_lock);
		if (error)
			return error;
		room_has_now(room, from);
	}
	return 0;
}

/* Has the pieces beside the disk go back to their places. The caller holds spare_lock. */
static int room_go_back(struct room *room)
{
	struct hosted_about about;
	int place, error;
	u64 at;

	if (!room->used)
		return 0;
	error = hosted_host->file_about(room->open, &about);
	if (error)
		return error;
	for (place = 0; place < PLACES; place++) {
		if (!room->head->piece[place])
			continue;
		at = (room->head->piece[place] - 1) * PIECE;
		error = room_fill(room, at, min_t(u64, PIECE, about.size - at));
		if (error)
			return error;
	}
	/* Nobody reads or writes the disk until all of them are where they belong, for good. */
	down_write(&room->lock);
	for (place = 0; !error && place < PLACES; place++) {
		if (!room->head->piece[place])
			continue;
		at = (room->head->piece[place] - 1) * PIECE;
		error = room_copy(room, room->spare, place_at(place), room->open, at,
				  min_t(u64, PIECE, about.size - at));
	}
	if (!error)
		error = hosted_host->file_sync(room->open);
	if (!error) {
		memcpy(room->page, room->head, PAGE_SIZE);
		memset(room->head->piece, 0, sizeof(room->head->piece));
		error = room_say(room);
		/* They are the same in both files, and what the page says counts. */
		if (error)
			memcpy(room->head, room->page, PAGE_SIZE);
		else
			WRITE_ONCE(room->used, 0);
	}
	up_write(&room->lock);
	return error;
}

/*
 * Opens the file beside the disk's, and makes it when there is none. When it holds pieces of the
 * disk it says which.
 */
static int room_open_spare(struct room *room)
{
	char *path = kasprintf(GFP_KERNEL, "%s.spare", room->path);
	struct hosted_about about;
	unsigned int place;
	const char *inside;
	long folder, answer;

	if (!path)
		return -ENOMEM;
	inside = strchr(path, '/');
	answer = folder = inside ? hosted_host->folder_find(path, inside - path) : -EINVAL;
	if (folder < 0)
		goto free;
	answer = hosted_host->file_make(folder, inside, strlen(inside), HOSTED_FILE, &about);
	if (answer && answer != -EEXIST)
		goto free;
	answer = hosted_host->file_open(folder, inside, strlen(inside), HOSTED_READ | HOSTED_WRITE,
					&about, &room->spare);
	if (answer) {
		room->spare = 0;
		goto free;
	}
	if (about.size < SPARE)
		goto free;
	answer = hosted_host->file_read(room->spare, 0, (void *)room->head, PAGE_SIZE);
	if (answer != PAGE_SIZE) {
		answer = answer < 0 ? answer : -EIO;
		hosted_host->file_close(room->spare);
		room->spare = 0;
		goto free;
	}
	answer = 0;
	if (room->head->magic != SPARE_MAGIC) {
		memset(room->head, 0, PAGE_SIZE);
		goto free;
	}
	room->ready = true;
	for (place = 0; place < PLACES; place++)
		room->used += !!room->head->piece[place];
free:
	kfree(path);
	return answer;
}

/*
 * Has the pieces go back, and the file beside the disk's have its room: then things can be added.
 * The caller holds spare_lock.
 */
static int room_settle(struct room *room)
{
	int error = room->spare ? 0 : room_open_spare(room);

	if (!error)
		error = room_go_back(room);
	if (!error && !room->ready) {
		error = hosted_host->file_reserve(room->spare, 0, SPARE);
		if (!error) {
			room->head->magic = SPARE_MAGIC;
			error = room_say(room);
		}
		room->ready = !error;
	}
	if (error == -EDQUOT)
		error = -ENOSPC;
	if (!error)
		WRITE_ONCE(room->tight, false);
	return error;
}

int room_to_add(struct room *room)
{
	int error;

	if (likely(!READ_ONCE(room->tight)))
		return 0;
	mutex_lock(&room->spare_lock);
	error = READ_ONCE(room->tight) ? room_settle(room) : 0;
	mutex_unlock(&room->spare_lock);
	return error;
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
	int error;
	u64 at;

	if (!room)
		return;
	at = disk_byte(bh->b_bdev, bh->b_blocknr, bh->b_size);
	error = room_have(room, at, bh->b_size, bdev_nr_bytes(bdev_whole(bh->b_bdev)), false);
	if (error)
		pr_err_ratelimited("%s: no room for byte %llu, which the journal keeps: %d\n",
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

/*
 * A part of a journal on the disk gets its room. Without it nothing on the disk could be changed, not
 * even taken away, and an error here has Android look for a way to repair a disk that is whole. So
 * the kernel ends with the reason. It can only be so before the journal had its room once.
 */
static void room_journal_part(struct room *room, u64 at, u64 length)
{
	int error = room_fill(room, at, length);

	if (error == -ENOSPC)
		panic("%s: the host's volume is full: it has no room for the %llu bytes of a journal",
		      room->name, length);
	if (error)
		pr_err("%s: %llu bytes of a journal at byte %llu are not kept room for: %d\n",
		       room->name, length, at, error);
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

struct room * __init room_start(const char *name, const char *path, unsigned long open)
{
	struct room *room = kzalloc(sizeof(*room), GFP_KERNEL);
	int error = -ENOMEM;

	if (!room)
		return ERR_PTR(error);
	BUILD_BUG_ON(sizeof(struct spare_head) > PAGE_SIZE);
	room->name = name;
	room->open = open;
	init_rwsem(&room->lock);
	xa_init(&room->kept);
	mutex_init(&room->spare_lock);
	room->path = kstrdup(path, GFP_KERNEL);
	room->head = (void *)get_zeroed_page(GFP_KERNEL);
	room->page = (void *)__get_free_page(GFP_KERNEL);
	if (!room->path || !room->head || !room->page)
		goto end;
	mutex_lock(&room->spare_lock);
	error = room_settle(room);
	/* Things are refused until it has its room, and what is there is used. */
	if (error) {
		pr_err("%s: the host's volume has no room to keep beside it: %d\n", name, error);
		room->tight = true;
	}
	mutex_unlock(&room->spare_lock);
	/* A disk some of which cannot be read is not shown as one that is whole. */
	if (!error || error == -ENOSPC)
		return room;
end:
	room_end(room);
	return ERR_PTR(error);
}

void room_end(struct room *room)
{
	if (!room)
		return;
	if (room->spare)
		hosted_host->file_close(room->spare);
	xa_destroy(&room->kept);
	free_page((unsigned long)room->head);
	free_page((unsigned long)room->page);
	kfree(room->path);
	kfree(room);
}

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
 * What the ext4 no longer uses is given back to the host as it says so. A host may keep the room of a
 * piece until all of it is cleared in one call (file_clear), and an ext4 lets go of a few blocks at a
 * time. So when a part of a piece was cleared, the rest of it is read, and when it is zeros as well,
 * and no change of it is under way, the whole piece is cleared (room_rest()).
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
#include <linux/jbd2.h>
#include <linux/mutex.h>
#include <linux/pagemap.h>
#include <linux/rwsem.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/xarray.h>

#include <asm/host.h>

#include "bow.h"
#include "replay.h"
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
	/* The pieces that are known to have room: a bit for each. Set with spare_lock held. */
	struct xarray kept;
	/* The pieces where a journal is, which keep their room. */
	struct xarray journal;
	/* What the host keeps the room of until one call clears the whole of it, or 0. */
	unsigned long clears;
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

static bool room_among(struct xarray *pieces, u64 at)
{
	u64 piece = at / PIECE;
	void *entry = xa_load(pieces, piece / BITS_PER_XA_VALUE);

	return entry && xa_to_value(entry) & BIT(piece % BITS_PER_XA_VALUE);
}

static void room_add(struct xarray *pieces, u64 at, gfp_t gfp)
{
	u64 piece = at / PIECE;
	unsigned long index = piece / BITS_PER_XA_VALUE, bits = 0;
	void *entry;

	xa_lock(pieces);
	entry = xa_load(pieces, index);
	if (entry)
		bits = xa_to_value(entry);
	__xa_store(pieces, index, xa_mk_value(bits | BIT(piece % BITS_PER_XA_VALUE)), gfp);
	xa_unlock(pieces);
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

		if (!again && likely(room_among(&room->kept, from)))
			continue;
		mutex_lock(&room->spare_lock);
		if (place_of(room, piece) < 0) {
			error = room_fill(room, from, min_t(u64, PIECE, end - from));
			if (error == -ENOSPC)
				error = room_move(room, piece);
		}
		/* When there is no memory for it the host is asked again the next time. */
		if (!error)
			room_add(&room->kept, from, GFP_NOWAIT | __GFP_NOWARN);
		mutex_unlock(&room->spare_lock);
		if (error)
			return error;
	}
	return 0;
}

/* -------- what was cleared bit by bit -------- */

void room_cleared(struct room *room, unsigned long as_one)
{
	WRITE_ONCE(room->clears, as_one);
}

/*
 * Whether a change of the `length` bytes from byte `at` of `bdev` is under way: whoever changes a
 * block has it in the kernel's cache of the disk until it is in its place there. A buffer of a
 * journal is the journal's from before the change until then.
 */
static bool room_changes(struct block_device *bdev, u64 at, u64 length)
{
	struct address_space *mapping = bdev->bd_mapping;
	pgoff_t index = at >> PAGE_SHIFT, end = (at + length) >> PAGE_SHIFT;
	bool changes = false;

	for (; index < end && !changes; index++) {
		struct folio *folio = filemap_get_folio(mapping, index);
		struct buffer_head *head, *one;

		if (IS_ERR(folio))
			continue;
		spin_lock(&mapping->i_private_lock);
		head = one = folio_buffers(folio);
		if (!head)
			changes = folio_test_dirty(folio) || folio_test_writeback(folio);
		else
			do {
				changes |= buffer_jbd(one) || buffer_dirty(one);
				one = one->b_this_page;
			} while (one != head);
		spin_unlock(&mapping->i_private_lock);
		folio_put(folio);
	}
	return changes;
}

/*
 * Whether nothing needs the room of the piece at byte `at` of the disk, which is within `bdev`:
 * there are only zeros in it, and none of it is about to be written. `bytes` has room for `some`
 * bytes, whole pages. The caller holds `lock`.
 */
static bool room_unused(struct room *room, struct block_device *bdev, u64 at, char *bytes,
			unsigned long some)
{
	u64 start = (u64)bdev->bd_start_sect << SECTOR_SHIFT;
	unsigned long done;

	if ((room->used && place_of(room, at / PIECE) >= 0) || room_among(&room->journal, at) ||
	    room_changes(bdev, at - start, PIECE))
		return false;
	for (done = 0; done < PIECE; done += some) {
		long got = hosted_host->file_read(room->open, at + done, bytes, some);

		if (got != some || memchr_inv(bytes, 0, some))
			return false;
	}
	return true;
}

/* Gives the room of the piece at byte `at` back when nothing needs it. */
static void room_piece(struct room *room, struct block_device *bdev, u64 at)
{
	u64 start = (u64)bdev->bd_start_sect << SECTOR_SHIFT;
	unsigned int order = get_order(PIECE);
	struct page *pages;
	bool unused;

	/* What another part of the disk does with its share of a piece is not known here. */
	if (at < start || at + PIECE > start + bdev_nr_bytes(bdev))
		return;
	pages = alloc_pages(GFP_NOIO | __GFP_NORETRY | __GFP_NOWARN, order);
	if (!pages) {
		order = 0;
		pages = alloc_page(GFP_NOIO);
		if (!pages)
			return;
	}
	/* Mostly the rest is in use still. Nobody waits while that is found out. */
	down_read(&room->lock);
	unused = room_unused(room, bdev, at, page_address(pages), PAGE_SIZE << order);
	up_read(&room->lock);
	if (unused) {
		mutex_lock(&room->spare_lock);
		down_write(&room->lock);
		/*
		 * Whoever is about to change a block sees that the piece has no room now, or is
		 * seen here to change it (room_keep_changed()).
		 */
		room_gone(room, at, PIECE);
		smp_mb();
		if (room_unused(room, bdev, at, page_address(pages), PAGE_SIZE << order))
			hosted_host->file_clear(room->open, at, PIECE);
		up_write(&room->lock);
		mutex_unlock(&room->spare_lock);
	}
	__free_pages(pages, order);
}

bool room_has_piece(struct room *room, u64 at, u64 length)
{
	return READ_ONCE(room->clears) <= PAGE_SIZE ||
	       round_up(at, (u64)PIECE) + PIECE <= at + length;
}

void room_rest(struct room *room, struct block_device *bdev, u64 at, u64 length)
{
	u64 end = at + length, first = round_down(at, (u64)PIECE);
	u64 last = round_down(end - 1, (u64)PIECE);

	/* The host gave all of it back already. */
	if (READ_ONCE(room->clears) <= PAGE_SIZE)
		return;
	/* With another disk on this one (dm-bow), what is about to be written is in that one's cache. */
	if (bdev->bd_holder && bdev->bd_holder_ops != &fs_holder_ops)
		return;
	if (at != first || end < first + PIECE)
		room_piece(room, bdev, first);
	if (last != first && end != last + PIECE)
		room_piece(room, bdev, last);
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
	struct block_device *bdev;
	int error;
	u64 at;

	if (!room)
		return;
	bdev = hosted_bow_under(bh->b_bdev);
	at = disk_byte(bdev, bh->b_blocknr, bh->b_size);
	error = room_have(room, at, bh->b_size, bdev_nr_bytes(bdev_whole(bdev)), false);
	if (error)
		pr_err_ratelimited("%s: no room for byte %llu, which the journal keeps: %d\n",
				   room->name, at, error);
}

/*
 * The block `bh`, which was given room, is the journal's to change now. When the room went between the
 * two (room_piece()), it is had again: from here on it stays.
 */
static int room_keep_changed(struct buffer_head *bh, int error)
{
	if (!error) {
		smp_mb();
		room_keep(bh);
	}
	return error;
}

int __real_jbd2_journal_get_write_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_write_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_write_access(handle_t *handle, struct buffer_head *bh)
{
	room_keep(bh);
	return room_keep_changed(bh, __real_jbd2_journal_get_write_access(handle, bh));
}

int __real_jbd2_journal_get_create_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_create_access(handle_t *handle, struct buffer_head *bh);
int __wrap_jbd2_journal_get_create_access(handle_t *handle, struct buffer_head *bh)
{
	room_keep(bh);
	return room_keep_changed(bh, __real_jbd2_journal_get_create_access(handle, bh));
}

/*
 * A part of a journal on the disk gets its room. Without it nothing on the disk could be changed, not
 * even taken away, and an error here has Android look for a way to repair a disk that is whole. So
 * the kernel ends with the reason. It can only be so before the journal had its room once.
 */
static void room_journal_part(struct room *room, u64 at, u64 length)
{
	u64 end = at + length, one;
	int error;

	/* It is said first: what is given room is not taken away again as zeros nobody needs. */
	mutex_lock(&room->spare_lock);
	for (one = round_down(at, (u64)PIECE); one < end; one += PIECE)
		room_add(&room->journal, one, GFP_KERNEL | __GFP_NOFAIL);
	mutex_unlock(&room->spare_lock);
	error = room_fill(room, at, length);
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
	struct block_device *bdev;

	if (!error)
		error = hosted_ext4_replayed(journal);
	if (error || !room)
		return error;
	bdev = hosted_bow_under(journal->j_dev);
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
			room_journal_part(room, disk_byte(bdev, first, journal->j_blocksize),
					  (u64)count * journal->j_blocksize);
		first = place;
		count = 1;
	}
	if (count)
		room_journal_part(room, disk_byte(bdev, first, journal->j_blocksize),
				  (u64)count * journal->j_blocksize);
	return 0;
}

#endif

/* -------- the disk's -------- */

struct room *room_start(const char *name, const char *path, unsigned long open)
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
	xa_init(&room->journal);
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
	xa_destroy(&room->journal);
	free_page((unsigned long)room->head);
	free_page((unsigned long)room->page);
	kfree(room->path);
	kfree(room);
}

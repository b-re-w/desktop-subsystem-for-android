// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the host's files of /data were as a checkpoint of its ext4 began.
 *
 * After an update, Android has dm-bow keep what the ext4 of /data was, block by block, until the
 * system is known to start (`checkpoint=block` in its fstab). When it does not start, the ext4 is put
 * back before it is mounted. What the files hold is not on the ext4's disk but in files of the host
 * (data.c), which dm-bow knows nothing of. So the same is done here for them, for the same time:
 *
 *  - The first change of a page of a host file since the checkpoint began first has what the page was
 *    put at the end of one file beside the host's files, `checkpoint`, and that on the host's disk.
 *    A page is kept once, and what was past the end of the host's file not at all: how long the file
 *    was is kept with it.
 *  - A file that was made since has nothing to keep. Its number is noted, so that its host file is
 *    emptied when the ext4, which will not know the file, goes back. The numbers go along with what is
 *    kept, or on their own before such files got 1 MiB more. The host's disk is not waited for: a number
 *    that a crash loses leaves that file its room until another has the number, as a crash does anyway.
 *  - A host file that was there is neither emptied nor cut while the checkpoint lasts (data.c), so
 *    what a removal lets go of is not copied. But one that was cut and is written again has its end
 *    kept, and is cut then.
 *
 * dm-bow says when it begins and when what changed stays. The first change after the beginning has the
 * file `checkpoint` made, with a number nobody else has, and the ext4 told that number, in an
 * attribute of its root. The ext4 is after that checkpoint as long as it has it: when dm-bow gives the
 * old ext4 back, the attribute is gone with the rest. So whoever mounts the ext4 next compares the two
 * (checkpoint_settle()). The same number: what changed stays, and the file goes. Another one or none:
 * each page goes back to its place, each file is as long as it was, and then the file goes.
 *
 * A crash at any point leaves the old files or the new ones:
 *
 *  - Before the ext4 has the number, nothing of the host's files has changed.
 *  - Between keeping a page and changing it, the page is put over itself.
 *  - A part of what was kept that is not whole is not on the host's disk as a whole, so nothing
 *    has changed that it stands for: it and what follows it count for nothing.
 *  - While things go back, the last kept go first, and the file is cut behind them only when they are
 *    on the host's disk. The next mount goes on with the rest. A volume that is full needs no room for
 *    both this way.
 *  - The commit is the removal of one name. dm-bow has let the ext4 stay by then, with the number.
 */

#define pr_fmt(fmt) "hosted_data: " fmt

#include <linux/blkdev.h>
#include <linux/crc32c.h>
#include <linux/cred.h>
#include <linux/err.h>
#include <linux/fs.h>
#include <linux/gfp.h>
#include <linux/mm.h>
#include <linux/mount.h>
#include <linux/mutex.h>
#include <linux/random.h>
#include <linux/sched/mm.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/xarray.h>
#include <linux/xattr.h>

#include <asm/host.h>

#include "bow.h"
#include "checkpoint.h"
#include "grow.h"

#define KEPT_MAGIC	0x7470656b78736463ULL
/* The most pages that are read, kept and written at a time, with the page that says what they are. */
#define KEPT_ORDER	4
#define KEPT_NAME	"/checkpoint"
/* How much goes back before the file it is kept in is cut. */
#define BACK_STEP	SZ_1M

/*
 * One entry of the file: a page with this, and the pages it is about after it. The numbers of files that
 * were made follow it in its page.
 */
struct kept_head {
	__le64 magic;
	/* Which checkpoint it is of, where in the file it is, and where the one before it is. */
	__le64 id;
	__le64 at;
	__le64 before;
	/* The inode number, 0 for an entry that is about none, and how long its host file was. */
	__le64 ino;
	__le64 length;
	/* The first page and how many, and a bit for each that was all zeros, which is not here. */
	__le64 index;
	__le32 count;
	__le32 zeros;
	/* How many numbers follow. */
	__le32 made;
	/* Of the whole entry, with this as 0. */
	__le32 sum;
	__le64 numbers[];
};
#define MADE_MOST	((PAGE_SIZE - sizeof(struct kept_head)) / sizeof(__le64))

/* What is known of a number whose file was there as the checkpoint began. */
struct kept_file {
	/* How long its host file was. */
	loff_t length;
	/* An entry says so. */
	bool said;
	/* The pages that are kept: a bit for each. */
	struct xarray pages;
};

struct checkpoint {
	struct checkpoint_of of;
	/* It lasts, or it is over, and there is none until the next start of the kernel. */
	bool lasts, over;
	/* Held while something is added to the file, and by who begins and ends it. */
	struct mutex lock;
	u64 id;
	/* The host's open file, where its next entry goes, and where its last one is. */
	unsigned long open;
	u64 end, last;
	/* Up to where the file has to be on the host's disk before anything changes. */
	u64 needed;
	/* By inode number: what is kept of its file, or a number for one that was made since. */
	struct xarray files;
	/* What the next entry is made in: its page with the numbers it will name, and pages. */
	struct kept_head *head;
	unsigned int order, made;
	/* How much was written to files that were made, while a number waits for an entry. */
	u64 loose;
	/* Held by who has the host write the file to its disk, alone or after `lock`. */
	struct mutex sync_lock;
	/* Up to where it is there. */
	u64 synced;
};

/* -------- entries -------- */

/* Pages for an entry, for as long as there is something to keep or to put back. */
static struct kept_head *head_get(unsigned int *order)
{
	struct page *pages = NULL;

	for (*order = KEPT_ORDER; !pages && *order > 1; --*order) {
		pages = alloc_pages(GFP_NOFS | __GFP_NORETRY | __GFP_NOWARN | __GFP_ZERO, *order);
		if (pages)
			break;
	}
	if (!pages)
		pages = alloc_pages(GFP_NOFS | __GFP_ZERO, *order);
	return pages ? page_address(pages) : NULL;
}

static void head_put(struct kept_head *head, unsigned int order)
{
	if (head)
		free_pages((unsigned long)head, order);
}

static unsigned long head_length(const struct kept_head *head)
{
	return PAGE_SIZE * (1 + le32_to_cpu(head->count) - hweight32(le32_to_cpu(head->zeros)));
}

static u32 head_sum(struct kept_head *head)
{
	__le32 said = head->sum;
	u32 sum;

	head->sum = 0;
	sum = crc32c(~0U, head, head_length(head));
	head->sum = said;
	return sum;
}

static int kept_path(const char *contents, char *room, size_t size)
{
	int length = snprintf(room, size, "%s" KEPT_NAME, contents);

	return length < size ? length : -ENAMETOOLONG;
}

/* The names in the folder the file is in are on the host's disk. */
static int folder_sync(unsigned long folder, const char *contents)
{
	struct hosted_about about;
	unsigned long open;
	long answer = hosted_host->file_open(folder, contents, strlen(contents), HOSTED_READ, &about,
					     &open);

	if (answer)
		return answer;
	answer = hosted_host->file_sync(open);
	hosted_host->file_close(open);
	return answer;
}

/* Takes away the file with what was kept, whose number the ext4 has or which has nothing in it. */
static int kept_remove(unsigned long folder, const char *contents)
{
	char path[256];
	int length = kept_path(contents, path, sizeof(path));
	long answer;

	if (length < 0)
		return length;
	answer = hosted_host->file_remove(folder, path, length, HOSTED_FILE);
	return answer ?: folder_sync(folder, contents);
}

/* -------- keeping -------- */

/*
 * Adds the entry that the head's `count` pages from `index` make, with the numbers that wait for one. The
 * caller holds `lock`.
 */
static int entry_add(struct checkpoint *now, unsigned long ino, u64 length, u64 index,
		     unsigned int count, u32 zeros)
{
	struct kept_head *head = now->head;
	unsigned long size;
	long put;

	head->magic = cpu_to_le64(KEPT_MAGIC);
	head->id = cpu_to_le64(now->id);
	head->at = cpu_to_le64(now->end);
	head->before = cpu_to_le64(now->last);
	head->ino = cpu_to_le64(ino);
	head->length = cpu_to_le64(length);
	head->index = cpu_to_le64(index);
	head->count = cpu_to_le32(count);
	head->zeros = cpu_to_le32(zeros);
	head->made = cpu_to_le32(now->made);
	head->sum = cpu_to_le32(head_sum(head));
	size = head_length(head);
	put = hosted_host->file_write(now->open, now->end, (void *)head, size);
	if (put < 0)
		return put;
	if (put != size)
		return -ENOSPC;
	now->last = now->end;
	WRITE_ONCE(now->end, now->end + size);
	now->made = 0;
	now->loose = 0;
	return 0;
}

/* Has the host's disk have the file up to `needed`. Who waits meanwhile has its own written with it. */
static int entry_sync(struct checkpoint *now, u64 needed)
{
	int error = 0;
	u64 end;

	if (READ_ONCE(now->synced) >= needed)
		return 0;
	mutex_lock(&now->sync_lock);
	if (now->synced < needed && READ_ONCE(now->lasts)) {
		end = READ_ONCE(now->end);
		error = hosted_host->file_sync(now->open);
		if (!error)
			WRITE_ONCE(now->synced, end);
	}
	mutex_unlock(&now->sync_lock);
	return error;
}

/* Has the ext4's root have the number of this checkpoint, on its disk. */
static int mark_write(struct checkpoint *now)
{
	struct super_block *ext4 = now->of.ext4;
	struct dentry *root = ext4->s_root;
	const struct cred *old = override_creds(now->of.creds);
	__le64 id = cpu_to_le64(now->id);
	int error = mnt_want_write(now->of.mnt);

	if (!error) {
		inode_lock(d_inode(root));
		error = __vfs_setxattr_noperm(&nop_mnt_idmap, root, CHECKPOINT_MARK, &id, sizeof(id), 0);
		inode_unlock(d_inode(root));
		mnt_drop_write(now->of.mnt);
	}
	if (!error) {
		down_read(&ext4->s_umount);
		error = ext4->s_op->sync_fs(ext4, 1);
		up_read(&ext4->s_umount);
	}
	revert_creds(old);
	return error;
}

/* dm-bow keeps what the ext4 changes from now on: so are the host's files. The caller holds `lock`. */
static int checkpoint_start(struct checkpoint *now)
{
	const struct checkpoint_of *of = &now->of;
	struct hosted_about about;
	char path[256];
	int length = kept_path(of->contents, path, sizeof(path));
	long error;

	if (length < 0)
		return length;
	if (!now->head)
		now->head = head_get(&now->order);
	if (!now->head)
		return -ENOMEM;
	do
		now->id = get_random_u64();
	while (!now->id);
	now->end = now->last = now->made = 0;
	now->loose = 0;
	/* One that is there is of a start of this that failed. */
	error = hosted_host->file_make(of->folder, path, length, HOSTED_FILE, &about);
	if (error && error != -EEXIST)
		return error;
	error = hosted_host->file_open(of->folder, path, length,
				       HOSTED_READ | HOSTED_WRITE | HOSTED_DIRECT, &about, &now->open);
	if (error)
		return error;
	error = hosted_host->file_resize(now->open, 0) ?:
		entry_add(now, 0, 0, 0, 0, 0) ?:
		(int)hosted_host->file_sync(now->open) ?:
		folder_sync(of->folder, of->contents) ?:
		mark_write(now);
	if (error) {
		hosted_host->file_close(now->open);
		now->open = 0;
		/* The ext4 may have the number all the same: then the file goes at the next mount. */
		kept_remove(of->folder, of->contents);
		return error;
	}
	now->synced = now->needed = now->end;
	smp_store_release(&now->lasts, true);
	return 0;
}

int checkpoint_look(struct checkpoint *now)
{
	int state;

	if (!now)
		return 0;
	if (smp_load_acquire(&now->lasts))
		return 1;
	if (READ_ONCE(now->over))
		return 0;
	state = hosted_bow_state(now->of.ext4->s_bdev);
	if (state < 0)
		return state;
	return state == BOW_TRIM ? 0 : CHECKPOINT_FIRST;
}

int checkpoint_lasts(struct checkpoint *now)
{
	int error = checkpoint_look(now), state;
	unsigned int nofs;

	if (error != CHECKPOINT_FIRST)
		return error;
	error = 0;
	state = hosted_bow_state(now->of.ext4->s_bdev);
	if (state < 0)
		return state;
	nofs = memalloc_nofs_save();
	mutex_lock(&now->lock);
	if (!now->lasts && !now->over) {
		if (state == BOW_CHECKPOINT)
			error = checkpoint_start(now);
		else
			WRITE_ONCE(now->over, true);
		if (error)
			pr_err_ratelimited("what /data was before the update cannot be kept, so nothing of it is changed: %d\n",
					   error);
	}
	if (!error)
		error = now->lasts;
	mutex_unlock(&now->lock);
	memalloc_nofs_restore(nofs);
	return error;
}

static bool page_kept(struct kept_file *file, u64 index)
{
	void *bits = xa_load(&file->pages, index / BITS_PER_XA_VALUE);

	return bits && xa_to_value(bits) & BIT(index % BITS_PER_XA_VALUE);
}

static void pages_keep(struct kept_file *file, u64 index, unsigned int count)
{
	for (; count; count--, index++) {
		unsigned long word = index / BITS_PER_XA_VALUE;
		void *bits = xa_load(&file->pages, word);

		xa_store(&file->pages, word,
			 xa_mk_value((bits ? xa_to_value(bits) : 0) | BIT(index % BITS_PER_XA_VALUE)),
			 GFP_NOFS | __GFP_NOFAIL);
	}
}

/* What is known of the number `ino`, whose host file is `open`. The caller holds `lock`. */
static struct kept_file *file_get(struct checkpoint *now, unsigned long ino, unsigned long open)
{
	struct kept_file *file = xa_load(&now->files, ino);
	struct hosted_about about;
	long error;

	if (file)
		return file;
	error = hosted_host->file_about(open, &about);
	if (error)
		return ERR_PTR(error);
	file = kzalloc(sizeof(*file), GFP_NOFS | __GFP_NOFAIL);
	file->length = about.size;
	xa_init(&file->pages);
	xa_store(&now->files, ino, file, GFP_NOFS | __GFP_NOFAIL);
	return file;
}

/* Keeps `count` pages from `index` of `file`, which the host has open as `open`. */
static int file_keep(struct checkpoint *now, unsigned long ino, struct kept_file *file,
		     unsigned long open, u64 index, unsigned int count, bool given)
{
	char *pages = (char *)now->head + PAGE_SIZE;
	unsigned long length = (unsigned long)count << PAGE_SHIFT;
	unsigned int i, kept = 0;
	u32 zeros = 0;
	long got = 0;
	int error;

	if (count) {
		got = hosted_host->file_read(open, index << PAGE_SHIFT, pages, length);
		if (got < 0)
			return got;
		memset(pages + got, 0, length - got);
	}
	for (i = 0; i < count; i++) {
		char *page = pages + ((unsigned long)i << PAGE_SHIFT);

		if (!memchr_inv(page, 0, PAGE_SIZE)) {
			zeros |= BIT(i);
			continue;
		}
		if (kept != i)
			memcpy(pages + ((unsigned long)kept << PAGE_SHIFT), page, PAGE_SIZE);
		kept++;
	}
	error = given ? 0 : now->of.take(now->of.data, (u64)(1 + kept) << PAGE_SHIFT);
	if (!error)
		error = entry_add(now, ino, file->length, index, count, zeros);
	if (error)
		return error;
	file->said = true;
	pages_keep(file, index, count);
	now->needed = now->end;
	return 0;
}

/*
 * `length` more bytes are about to be written to a file that was made. The numbers that wait are added
 * before they stand for more than a little of the host's room. That page is not asked room for: it is one
 * for 1 MiB that was, and what was written to a page in memory cannot be refused for it any more. The
 * caller holds `lock`.
 */
static void made_note(struct checkpoint *now, loff_t length)
{
	if (!now->made)
		return;
	now->loose += length;
	/* One that cannot be added is tried again with the next write. */
	if (now->loose >= BACK_STEP)
		entry_add(now, 0, 0, 0, 0, 0);
}

int checkpoint_gather(struct checkpoint *now, unsigned long ino, unsigned long open, loff_t pos,
		      loff_t length, bool given)
{
	int error = checkpoint_look(now);
	u64 index = pos >> PAGE_SHIFT, end;
	struct kept_file *file;
	unsigned int nofs;

	if (error <= 0 || length <= 0)
		return min(error, 0);
	error = 0;
	nofs = memalloc_nofs_save();
	mutex_lock(&now->lock);
	/* The changes stay by now. */
	if (!now->lasts)
		goto unlock;
	/* Nothing was there. */
	if (xa_is_value(xa_load(&now->files, ino))) {
		made_note(now, length);
		goto unlock;
	}
	file = file_get(now, ino, open);
	error = PTR_ERR_OR_ZERO(file);
	if (error)
		goto unlock;
	end = min(DIV_ROUND_UP_ULL(pos + length, PAGE_SIZE), DIV_ROUND_UP_ULL(file->length, PAGE_SIZE));
	while (!error && index < end) {
		unsigned int count = 0, most = (1U << now->order) - 1;

		if (page_kept(file, index)) {
			index++;
			continue;
		}
		while (count < most && index + count < end && !page_kept(file, index + count))
			count++;
		error = file_keep(now, ino, file, open, index, count, given);
		index += count;
		cond_resched();
	}
	/* Something is written past where the file ended: it is to end there again. */
	if (!error && !file->said)
		error = file_keep(now, ino, file, open, 0, 0, given);
unlock:
	mutex_unlock(&now->lock);
	memalloc_nofs_restore(nofs);
	return error;
}

int checkpoint_keep(struct checkpoint *now, unsigned long ino, unsigned long open, loff_t pos,
		    loff_t length)
{
	int error;

	if (!now)
		return 0;
	error = checkpoint_gather(now, ino, open, pos, length, false);
	return error ?: entry_sync(now, READ_ONCE(now->needed));
}

int checkpoint_take(struct checkpoint *now, unsigned long ino, loff_t pos)
{
	int error = checkpoint_look(now);
	struct kept_file *file;
	bool kept;

	if (error <= 0)
		return error;
	mutex_lock(&now->lock);
	file = xa_load(&now->files, ino);
	kept = !now->lasts || xa_is_value(file) ||
	       (file && file->said && (pos >= file->length || page_kept(file, pos >> PAGE_SHIFT)));
	mutex_unlock(&now->lock);
	return kept ? 0 : now->of.take(now->of.data, 2 * PAGE_SIZE);
}

void checkpoint_made(struct checkpoint *now, unsigned long ino)
{
	unsigned int nofs = memalloc_nofs_save();

	mutex_lock(&now->lock);
	if (now->lasts && !xa_load(&now->files, ino)) {
		xa_store(&now->files, ino, xa_mk_value(1), GFP_NOFS | __GFP_NOFAIL);
		/*
		 * An entry that has to be added soon takes it along. When none can be, the number is given
		 * up: its host file keeps its room after the ext4 goes back, until a file has the number.
		 */
		if (now->made == MADE_MOST && entry_add(now, 0, 0, 0, 0, 0))
			now->made = 0;
		now->head->numbers[now->made++] = cpu_to_le64(ino);
	}
	mutex_unlock(&now->lock);
	memalloc_nofs_restore(nofs);
}

bool checkpoint_may_cut(struct checkpoint *now, unsigned long ino)
{
	int lasts = checkpoint_look(now);

	return !lasts || (lasts > 0 && xa_is_value(xa_load(&now->files, ino)));
}

/* -------- the end -------- */

static void files_forget(struct checkpoint *now)
{
	struct kept_file *file;
	unsigned long ino;

	xa_for_each(&now->files, ino, file) {
		if (xa_is_value(file))
			continue;
		xa_destroy(&file->pages);
		kfree(file);
	}
	xa_destroy(&now->files);
}

/* Nothing is kept any more. The caller holds both locks. */
static void checkpoint_stop(struct checkpoint *now)
{
	WRITE_ONCE(now->lasts, false);
	WRITE_ONCE(now->over, true);
	if (now->open)
		hosted_host->file_close(now->open);
	now->open = 0;
	files_forget(now);
	head_put(now->head, now->order);
	now->head = NULL;
}

int checkpoint_commit(struct checkpoint *now)
{
	int error = 0, state;
	bool lasted;

	if (!now || READ_ONCE(now->over))
		return 0;
	state = hosted_bow_state(now->of.ext4->s_bdev);
	if (state != BOW_COMMITTED)
		return state < 0 ? state : -EBUSY;
	mutex_lock(&now->lock);
	mutex_lock(&now->sync_lock);
	lasted = now->lasts;
	checkpoint_stop(now);
	if (lasted)
		error = kept_remove(now->of.folder, now->of.contents);
	mutex_unlock(&now->sync_lock);
	mutex_unlock(&now->lock);
	if (error)
		pr_err("what /data was before the update stays on the host until the next start: %d\n",
		       error);
	return error;
}

struct checkpoint *checkpoint_begin(const struct checkpoint_of *of)
{
	struct checkpoint *now;

	if (!of->ext4->s_bdev || hosted_bow_state(of->ext4->s_bdev) == -ENODEV)
		return NULL;
	now = kzalloc(sizeof(*now), GFP_KERNEL);
	if (!now)
		return ERR_PTR(-ENOMEM);
	BUILD_BUG_ON((1U << KEPT_ORDER) - 1 > BITS_PER_TYPE(__le32));
	now->of = *of;
	mutex_init(&now->lock);
	mutex_init(&now->sync_lock);
	xa_init(&now->files);
	return now;
}

void checkpoint_end(struct checkpoint *now)
{
	if (!now)
		return;
	checkpoint_stop(now);
	kfree(now);
}

/* -------- going back -------- */

/* Going back: the file with what was kept, and the host's file that things go back to. */
struct back {
	struct super_block *ext4;
	unsigned long folder;
	const char *contents;
	unsigned long kept;
	struct kept_head *head;
	unsigned int order;
	u64 id;
	unsigned long ino, open;
};

/* Reads the entry at byte `at`: 1, or 0 when no whole one is there, or an error. */
static int entry_read(struct back *back, u64 at)
{
	struct kept_head *head = back->head;
	long got = hosted_host->file_read(back->kept, at, (void *)head, PAGE_SIZE);
	unsigned long rest;
	u32 count;

	if (got < 0)
		return got;
	count = le32_to_cpu(head->count);
	if (got != PAGE_SIZE || le64_to_cpu(head->magic) != KEPT_MAGIC ||
	    le64_to_cpu(head->at) != at || (back->id && le64_to_cpu(head->id) != back->id) ||
	    count >= 1U << KEPT_ORDER || le32_to_cpu(head->zeros) >> count ||
	    le32_to_cpu(head->made) > MADE_MOST)
		return 0;
	rest = head_length(head) - PAGE_SIZE;
	if (rest) {
		got = hosted_host->file_read(back->kept, at + PAGE_SIZE, (char *)head + PAGE_SIZE, rest);
		if (got < 0)
			return got;
		if (got != rest)
			return 0;
	}
	return head_sum(head) == le32_to_cpu(head->sum);
}

/* Opens the host's file of `ino`, and has it be no longer than `length`. 0 for a file that is not there. */
static long back_open(struct back *back, unsigned long ino, loff_t length)
{
	struct hosted_about about;
	unsigned long open;
	char path[256];
	int room = hosted_data_path(back->contents, ino, path, sizeof(path));
	long error;

	if (room >= sizeof(path))
		return -ENAMETOOLONG;
	error = hosted_host->file_open(back->folder, path, room,
				       HOSTED_READ | HOSTED_WRITE | HOSTED_DIRECT, &about, &open);
	if (error)
		return error == -ENOENT ? 0 : error;
	if (about.size > length)
		error = hosted_host->file_resize(open, length);
	if (error)
		hosted_host->file_close(open);
	return error ?: (long)open;
}

/* What went back is on the host's disk: all of it is of the file that is open. */
static int back_sync(struct back *back)
{
	long error = 0;

	if (back->open) {
		error = hosted_host->file_sync(back->open);
		hosted_host->file_close(back->open);
	}
	back->open = 0;
	back->ino = 0;
	return error;
}

/*
 * Has the `length` bytes from `at` of the file that is open be zeros. Where the ext4 has blocks they were
 * written, or given, and take the host's room as before: nobody would know otherwise that it is the file's.
 */
static long back_zeros(struct back *back, loff_t at, unsigned long length)
{
	struct inode *inode = hosted_ext4_file(back->ext4, back->ino);
	loff_t end = at + length, has, past;
	long done = 0;

	if (IS_ERR(inode)) {
		if (PTR_ERR(inode) != -ESTALE)
			return PTR_ERR(inode);
		done = hosted_host->file_clear(back->open, at, length);
		return min(done, 0L);
	}
	while (done >= 0 && at < end) {
		has = at;
		if (!hosted_ext4_having(inode, &has, end, &past))
			has = past = end;
		if (at < has)
			done = hosted_host->file_clear(back->open, at, has - at);
		for (at = has; done >= 0 && at < past; at += PAGE_SIZE) {
			done = hosted_host->file_write(back->open, at, page_address(ZERO_PAGE(0)),
						       PAGE_SIZE);
			if (done >= 0 && done != PAGE_SIZE)
				done = -ENOSPC;
		}
	}
	iput(inode);
	return min(done, 0L);
}

/* Puts the pages of the entry that was read back in their places. */
static int entry_back(struct back *back)
{
	struct kept_head *head = back->head;
	unsigned int count = le32_to_cpu(head->count), i, run, kept = 0;
	u32 zeros = le32_to_cpu(head->zeros);
	u64 index = le64_to_cpu(head->index);

	for (i = 0; i < count; i = run) {
		bool zero = zeros & BIT(i);
		unsigned long length;
		long done;

		for (run = i; run < count && !(zeros & BIT(run)) == !zero; run++)
			;
		length = (unsigned long)(run - i) << PAGE_SHIFT;
		if (zero) {
			done = back_zeros(back, (index + i) << PAGE_SHIFT, length);
			if (done < 0)
				return done;
			continue;
		}
		done = hosted_host->file_write(back->open, (index + i) << PAGE_SHIFT,
					       (char *)head + PAGE_SIZE * (1 + kept), length);
		if (done != length)
			return done < 0 ? done : -ENOSPC;
		kept += run - i;
	}
	/* A last page that was not whole was kept as one. */
	return hosted_host->file_resize(back->open, le64_to_cpu(head->length));
}

/*
 * Goes over what was kept from the start: finds the last whole entry, and cuts what is longer than it
 * was, so that what goes back has that room. Returns where the last entry is, or an error.
 */
static s64 back_cut(struct back *back)
{
	u64 at = 0, last = 0;
	unsigned int i;
	int whole;

	while ((whole = entry_read(back, at)) > 0) {
		struct kept_head *head = back->head;
		unsigned long ino = le64_to_cpu(head->ino);
		long open;

		for (i = 0; i < le32_to_cpu(head->made); i++) {
			open = back_open(back, le64_to_cpu(head->numbers[i]), 0);
			if (open < 0)
				return open;
			if (open)
				hosted_host->file_close(open);
		}
		if (ino) {
			open = back_open(back, ino, le64_to_cpu(head->length));
			if (open < 0)
				return open;
			if (open)
				hosted_host->file_close(open);
		}
		last = at;
		at += head_length(head);
		cond_resched();
	}
	return whole < 0 ? whole : last;
}

/* The ext4 is what it was before the checkpoint: so are the host's files after this. */
static int back_all(struct back *back)
{
	s64 at = back_cut(back);
	u64 cut = 0, behind = 0;
	int error = 0, whole;

	if (at < 0)
		return at;
	/* The entry at the start says only which checkpoint it is. */
	while (!error && at > 0) {
		struct kept_head *head = back->head;
		unsigned long ino;

		whole = entry_read(back, at);
		if (whole <= 0)
			return whole ?: -EIO;
		ino = le64_to_cpu(head->ino);
		if (back->open && (ino != back->ino || behind >= BACK_STEP)) {
			/* The entries from `cut` on are done with. */
			error = back_sync(back) ?: hosted_host->file_resize(back->kept, cut);
			behind = 0;
			if (error)
				break;
		}
		if (ino && !back->open) {
			long open = back_open(back, ino, le64_to_cpu(head->length));

			if (open < 0)
				return open;
			back->open = open;
			back->ino = ino;
		}
		/* A host file is never removed, so one that is not there never held anything. */
		if (back->open)
			error = entry_back(back);
		cut = at;
		behind += head_length(head);
		at = le64_to_cpu(head->before);
		cond_resched();
	}
	return error ?: back_sync(back);
}

int checkpoint_settle(struct super_block *ext4, unsigned long folder, const char *contents)
{
	struct back back = { .ext4 = ext4, .folder = folder, .contents = contents };
	struct dentry *root = ext4->s_root;
	struct hosted_about about;
	unsigned int nofs;
	char path[256];
	__le64 mark = 0;
	int length = kept_path(contents, path, sizeof(path)), got;
	long error;

	if (length < 0)
		return length;
	error = hosted_host->file_open(folder, path, length,
				       HOSTED_READ | HOSTED_WRITE | HOSTED_DIRECT, &about, &back.kept);
	if (error)
		return error == -ENOENT ? 0 : error;
	nofs = memalloc_nofs_save();
	/* The ext4 may still go back, which only its next mount after that can tell. */
	error = -EBUSY;
	if (ext4->s_bdev && hosted_bow_state(ext4->s_bdev) == BOW_CHECKPOINT)
		goto close;
	got = __vfs_getxattr(root, d_inode(root), CHECKPOINT_MARK, &mark, sizeof(mark));
	error = got;
	if (got < 0 && got != -ENODATA)
		goto close;
	error = -ENOMEM;
	/* As large as whoever kept them had it, which may be more than there is at once here. */
	back.order = KEPT_ORDER;
	back.head = (void *)__get_free_pages(GFP_NOFS | __GFP_RETRY_MAYFAIL, KEPT_ORDER);
	if (!back.head)
		goto close;
	error = entry_read(&back, 0);
	if (error < 0)
		goto close;
	/* Without a first entry nothing was changed yet. */
	if (error) {
		back.id = le64_to_cpu(back.head->id);
		error = 0;
		if (got != sizeof(mark) || le64_to_cpu(mark) != back.id) {
			pr_info("the ext4 is what it was before an update: so are the files it names\n");
			error = back_all(&back);
			if (back.open)
				hosted_host->file_close(back.open);
		}
	}
close:
	hosted_host->file_close(back.kept);
	if (!error)
		error = kept_remove(folder, contents);
	head_put(back.head, back.order);
	memalloc_nofs_restore(nofs);
	if (error)
		pr_err("what /data's files were before an update is still kept, and they are left alone: %ld\n",
		       error);
	return error;
}

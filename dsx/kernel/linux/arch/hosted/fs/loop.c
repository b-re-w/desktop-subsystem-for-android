// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * File systems in a file that is the host's own pages.
 *
 * Android keeps parts of its system (APEXes) as an ext4 each, in a file of a disk that is a file
 * of the host (disk.c), and mounts them through loop devices. The pages of the outer file are the
 * host's. A loop device is a disk like any other to the kernel though, which would read each page
 * of the inner files into memory of its own: a second copy of what the host has already.
 *
 * So an ext4 that is mounted to be read only from such a loop device gets the outer file's pages
 * themselves (DAX): each page of the loop device is a page of the outer file, whose place on its
 * own disk the outer file system says, and that disk shows it. The loop device still reads what
 * the file system keeps to know its files.
 *
 * A hole in the outer file is no page of the host's: mkfs.erofs leaves out each page of zeros
 * when it keeps equal pages once, and an ext4 always has some. A page of an inner file that is
 * such a hole is a hole of that file (hosted_loop_holes()), which the kernel reads as zeros and
 * maps its one page of zeros for. A file system that gets its pages this way is only read, so
 * nothing is ever written to that page or to the host's.
 *
 * An ext4 that is mounted to be read only and still does not get the host's pages says why in the
 * kernel's log: its files' pages are then in memory twice.
 */

#define pr_fmt(fmt) "hosted_loop: " fmt

#include <linux/blkdev.h>
#include <linux/dax.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/fs_context.h>
#include <linux/iomap.h>
#include <linux/kdev_t.h>
#include <linux/list.h>
#include <linux/magic.h>
#include <linux/major.h>
#include <linux/mutex.h>
#include <linux/pagemap.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/string.h>

#include "loop.h"

#include <../fs/erofs/internal.h>
/* Both have macros of these names, for options that this file asks neither for. */
#undef clear_opt
#undef set_opt
#undef test_opt
#include <../fs/ext4/ext4.h>

#include "loop-offsets.h"

typedef int (*fill_super_t)(struct super_block *sb, struct fs_context *fc);

/* A loop device whose file's pages a mount uses. */
struct shown {
	struct list_head list;
	struct block_device *bdev;
	/* What the file system asks for the pages, and the file they are in, held open. */
	struct dax_device *dax;
	struct file *file;
	/* The file's first page that is the loop device's, and how many are. */
	pgoff_t first;
	pgoff_t pages;
	/* The disk of the file's file system, and the page of it that this begins at. */
	struct dax_device *outer;
	pgoff_t outer_first;
};

static LIST_HEAD(all_shown);
static DEFINE_SPINLOCK(shown_lock);

struct dax_device *__real_fs_dax_get_by_bdev(struct block_device *bdev, u64 *start, void *holder,
					     const struct dax_holder_operations *operations);
struct dax_device *__wrap_fs_dax_get_by_bdev(struct block_device *bdev, u64 *start, void *holder,
					     const struct dax_holder_operations *operations);
void __real_fs_put_dax(struct dax_device *dax, void *holder);
void __wrap_fs_put_dax(struct dax_device *dax, void *holder);
int __real_get_tree_bdev(struct fs_context *fc, fill_super_t fill_super);
int __wrap_get_tree_bdev(struct fs_context *fc, fill_super_t fill_super);

/* Which page of the outer disk page `page` of the file is, or 0, which is never a file's: a hole. */
static pgoff_t outer_page(struct shown *shown, pgoff_t page)
{
	sector_t block = shown->first + page;

	return bmap(file_inode(shown->file), &block) ? 0 : block;
}

static long shown_direct_access(struct dax_device *dax, pgoff_t page, long count,
				enum dax_access_mode mode, void **address, unsigned long *pfn)
{
	struct shown *shown = dax_get_private(dax);
	long there, together = 1;
	pgoff_t at;

	if (!shown)
		return -ENXIO;
	if (page >= shown->pages)
		return -ERANGE;
	at = outer_page(shown, page);
	if (!at)
		return -EIO;
	there = dax_direct_access(shown->outer, shown->outer_first + at, count, mode, address,
				  pfn);
	if (there <= 0)
		return there ?: -EIO;
	/* Pages that follow each other in the file may be anywhere on the disk. */
	there = min3(there, count, (long)(shown->pages - page));
	while (together < there && outer_page(shown, page + together) == at + together)
		together++;
	return together;
}

/*
 * What the inner file system says of a part of a file that begins at iter->pos, made shorter so
 * that all of it is pages of the host's, or all of it holes of the outer file: holes of this file
 * too then. The callers go on where it ends.
 */
void hosted_loop_holes(struct iomap_iter *iter)
{
	struct iomap *map = &iter->iomap;
	struct shown *shown = NULL, *one;
	loff_t start = round_down(iter->pos, PAGE_SIZE), at, end;
	pgoff_t page;
	bool hole;

	if (iter->inode->i_sb->s_magic != EXT4_SUPER_MAGIC || map->type != IOMAP_MAPPED)
		return;
	/* It stays while the file system is mounted, as it is during the call. */
	spin_lock(&shown_lock);
	list_for_each_entry(one, &all_shown, list)
		if (one->dax == map->dax_dev)
			shown = one;
	spin_unlock(&shown_lock);
	if (!shown)
		return;
	page = (map->addr + (start - map->offset)) >> PAGE_SHIFT;
	hole = !outer_page(shown, page);
	end = min_t(loff_t, map->offset + map->length, iter->pos + iter->len);
	for (at = start + PAGE_SIZE; at < end; at += PAGE_SIZE)
		if (!outer_page(shown, ++page) != hole)
			break;
	if (at < map->offset + map->length)
		map->length = at - map->offset;
	if (!hole)
		return;
	map->type = IOMAP_HOLE;
	map->addr = IOMAP_NULL_ADDR;
	map->length -= start - map->offset;
	map->offset = start;
}

static int shown_zero_page_range(struct dax_device *dax, pgoff_t page, size_t count)
{
	return -EROFS;
}

static const struct dax_operations shown_operations = {
	.direct_access		= shown_direct_access,
	.zero_page_range	= shown_zero_page_range,
};

static void shown_free(struct shown *shown)
{
	if (shown->dax) {
		kill_dax(shown->dax);
		put_dax(shown->dax);
	}
	if (shown->outer)
		__real_fs_put_dax(shown->outer, NULL);
	fput(shown->file);
	kfree(shown);
}

/* Takes the one that is `dax`, or that `bdev` has, off the list. */
static struct shown *shown_take(struct dax_device *dax, struct block_device *bdev)
{
	struct shown *shown;

	spin_lock(&shown_lock);
	list_for_each_entry(shown, &all_shown, list) {
		if (shown->dax != dax && shown->bdev != bdev)
			continue;
		list_del(&shown->list);
		spin_unlock(&shown_lock);
		return shown;
	}
	spin_unlock(&shown_lock);
	return NULL;
}

/* The file behind the loop device `bdev`, held, and the byte of it that the device begins at. */
static struct file *loop_file(struct block_device *bdev, loff_t *offset)
{
	void *loop = bdev->bd_disk->private_data;
	struct file *file = NULL;

	mutex_lock(loop + LOOP_MUTEX);
	if (*(int *)(loop + LOOP_STATE) == LOOP_IS_BOUND) {
		file = get_file(*(struct file **)(loop + LOOP_FILE));
		*offset = *(loff_t *)(loop + LOOP_FILE_OFFSET);
	}
	mutex_unlock(loop + LOOP_MUTEX);
	return file;
}

/*
 * Whether the pages of `file` are the host's: its file system is an EROFS on one disk, to which
 * it says where they are, and none of them changes.
 */
static bool file_is_shown(struct file *file)
{
	struct inode *inode = file_inode(file);
	struct super_block *sb = inode->i_sb;

	return S_ISREG(inode->i_mode) && IS_DAX(inode) && sb->s_magic == EROFS_SUPER_MAGIC_V1 &&
	       sb->s_bdev && sb->s_blocksize == PAGE_SIZE && !EROFS_SB(sb)->devs->extra_devices;
}

/* Whether the ext4 on `bdev` can have its files' pages from a device: it has to say itself. */
static bool ext4_can_show(struct block_device *bdev)
{
	struct folio *folio = read_mapping_folio(bdev->bd_mapping, 0, NULL);
	const struct ext4_super_block *super;
	bool can;

	if (IS_ERR(folio))
		return false;
	super = folio_address(folio) + SZ_1K;
	can = super->s_magic == cpu_to_le16(EXT4_SUPER_MAGIC) &&
	      le32_to_cpu(super->s_log_block_size) == PAGE_SHIFT - EXT4_MIN_BLOCK_LOG_SIZE &&
	      !(super->s_feature_incompat & cpu_to_le32(EXT4_FEATURE_INCOMPAT_INLINE_DATA));
	folio_put(folio);
	return can;
}

/*
 * Why the pages of the ext4 on the loop device `bdev`, which begins at byte `offset` of `file`,
 * cannot be the host's, or NULL when they can.
 */
static const char *why_not(struct block_device *bdev, struct file *file, loff_t offset)
{
	loff_t bytes = bdev_nr_bytes(bdev);

	if (!file_is_shown(file))
		return "the file is not one that is the host's own pages";
	/* The bytes after a file's last whole page may be beside what the file system keeps. */
	if (!bytes || !PAGE_ALIGNED(offset) || !PAGE_ALIGNED(bytes) ||
	    offset + bytes > round_down(i_size_read(file_inode(file)), PAGE_SIZE))
		return "it is not whole pages of the file";
	if (!ext4_can_show(bdev))
		return "its blocks are of another size, or it may keep files in its inodes";
	return NULL;
}

static void say_twice(struct block_device *bdev, struct file *file, const char *why)
{
	pr_warn("%pg: %pD4, on %s, is in memory twice: %s\n", bdev, file,
		file_inode(file)->i_sb->s_type->name, why);
}

/* Has the pages of `bdev` shown to who mounts it, if they are the host's. */
static bool shown_make(struct block_device *bdev)
{
	loff_t offset;
	const char *why;
	struct shown *shown;
	struct file *file;
	u64 start = 0;

	if (MAJOR(bdev->bd_dev) != LOOP_MAJOR || bdev_is_partition(bdev))
		return false;
	file = loop_file(bdev, &offset);
	if (!file)
		return false;
	why = why_not(bdev, file, offset);
	if (why)
		goto put;
	why = "the kernel has no memory to keep where they are";
	shown = kzalloc(sizeof(*shown), GFP_KERNEL);
	if (!shown)
		goto put;
	shown->bdev = bdev;
	shown->file = file;
	shown->first = offset >> PAGE_SHIFT;
	shown->pages = bdev_nr_bytes(bdev) >> PAGE_SHIFT;
	shown->outer = __real_fs_dax_get_by_bdev(file_inode(file)->i_sb->s_bdev, &start, NULL,
						 NULL);
	if (!shown->outer)
		goto free;
	shown->outer_first = start >> PAGE_SHIFT;
	shown->dax = alloc_dax(shown, &shown_operations);
	if (IS_ERR(shown->dax)) {
		shown->dax = NULL;
		goto free;
	}
	spin_lock(&shown_lock);
	list_add(&shown->list, &all_shown);
	spin_unlock(&shown_lock);
	return true;
free:
	say_twice(bdev, file, "its disk does not show the host's pages");
	shown_free(shown);
	return false;
put:
	say_twice(bdev, file, why);
	fput(file);
	return false;
}

/* What ext4 fills a super block with, always the same: learnt as it first mounts. */
static fill_super_t ext4_fill;

/*
 * Mounts an ext4 for the first time, whose disk is open by now. When the disk's pages are the
 * host's, it is mounted as if its options had said to use them.
 */
static int fill_shown(struct super_block *sb, struct fs_context *fc)
{
	bool made = shown_make(sb->s_bdev);
	int error = 0;

	if (made)
		error = vfs_parse_fs_string(fc, "dax", "always");
	if (!error)
		error = READ_ONCE(ext4_fill)(sb, fc);
	/* Who mounted it gave it back already if it had taken it. */
	if (made && error) {
		struct shown *shown = shown_take(NULL, sb->s_bdev);

		if (shown)
			shown_free(shown);
	}
	return error;
}

/* Every file system on one disk is mounted through this (--wrap in the Makefile). */
int __wrap_get_tree_bdev(struct fs_context *fc, fill_super_t fill_super)
{
	if (!(fc->sb_flags & SB_RDONLY) || strcmp(fc->fs_type->name, "ext4"))
		return __real_get_tree_bdev(fc, fill_super);
	WRITE_ONCE(ext4_fill, fill_super);
	return __real_get_tree_bdev(fc, fill_shown);
}

struct dax_device *__wrap_fs_dax_get_by_bdev(struct block_device *bdev, u64 *start, void *holder,
					     const struct dax_holder_operations *operations)
{
	struct dax_device *dax = NULL;
	struct shown *shown;

	spin_lock(&shown_lock);
	list_for_each_entry(shown, &all_shown, list)
		if (shown->bdev == bdev)
			dax = shown->dax;
	spin_unlock(&shown_lock);
	if (!dax)
		return __real_fs_dax_get_by_bdev(bdev, start, holder, operations);
	*start = 0;
	return dax;
}

void __wrap_fs_put_dax(struct dax_device *dax, void *holder)
{
	struct shown *shown = dax ? shown_take(dax, NULL) : NULL;

	if (shown)
		shown_free(shown);
	else
		__real_fs_put_dax(dax, holder);
}

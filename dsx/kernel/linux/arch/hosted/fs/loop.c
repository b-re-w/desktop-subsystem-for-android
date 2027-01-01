// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * File systems in a file that is the host's own pages.
 *
 * Android keeps parts of its system in files that hold a file system each: its APEXes, an ext4
 * or an EROFS, mounted through loop devices, and the packages of DSA's, an EROFS mounted from the
 * file itself. The kernel would read each page of the files in there into memory of its own: a
 * second copy of what the host has already.
 *
 * So such a file system, mounted to be read only, gets the pages of the outer file themselves
 * (DAX). The outer file is one of two kinds:
 *
 * - A file on a disk that is a file of the host (disk.c), in an EROFS that uses that disk's pages.
 *   Each page of the outer file is a page of that disk, whose place the EROFS says.
 * - A file of hosted_data (data.c) that is not encrypted, as Android's updated APEXes and those it
 *   unpacked are. What it holds is in a file of the host as it is, which is shown a piece at a
 *   time (pieces.c). Nobody may write the outer file for as long as it is mounted. What an
 *   encrypted file holds is decrypted in no cache of the host's, so a file system in one is
 *   mounted as ever.
 *
 * Between the loop device and the file system there may be a disk of dm-verity, as Android has it
 * for an APEX that was not in its image: each page is checked as it is used first (checked.c).
 * What the file system keeps to know its files is still read through the devices.
 *
 * A hole in a file of an EROFS is no page of the host's: mkfs.erofs leaves out each page of zeros
 * when it keeps equal pages once, and an ext4 always has some. A page of an inner file that is
 * such a hole is a hole of that file (hosted_loop_holes()), which the kernel reads as zeros and
 * maps its one page of zeros for. A file system that gets its pages this way is only read, so
 * nothing is ever written to that page or to the host's.
 *
 * A file system whose pages are not the host's is mounted as ever, and the kernel's log says so,
 * with why: what is read of its files is then in memory twice.
 */

#define pr_fmt(fmt) "hosted_loop: " fmt

#include <linux/blkdev.h>
#include <linux/cred.h>
#include <linux/dax.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/fs_context.h>
#include <linux/iomap.h>
#include <linux/list.h>
#include <linux/magic.h>
#include <linux/major.h>
#include <linux/mutex.h>
#include <linux/pagemap.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/string.h>

#include <../fs/erofs/internal.h>
/* Both have macros of these names, for options that this file asks neither for. */
#undef clear_opt
#undef set_opt
#undef test_opt
#include <../fs/ext4/ext4.h>

#include <asm/host.h>

#include "checked.h"
#include "data.h"
#include "loop.h"
#include "loop-offsets.h"
#include "pieces.h"
#include "places.h"
#include "replay.h"

/* A file whose pages a mount uses, as those of a disk. */
struct shown {
	struct list_head list;
	/* The disk that is mounted, NULL for a file that is mounted itself. */
	struct block_device *bdev;
	/* What the file system asks for the pages, and the file they are in, held open. */
	struct dax_device *dax;
	struct file *file;
	/* The file's first page that is the disk's, and how many are. */
	pgoff_t first;
	pgoff_t pages;
	/* What checks each page before its first use, NULL when nothing does. */
	struct checked *checked;
	/* In an EROFS: the disk of the file's file system, and the page of it that begins it. */
	struct dax_device *outer;
	pgoff_t outer_first;
	/* In hosted_data: the pages of the host's file, which nobody may write meanwhile. */
	struct pieces pieces;
	bool in_data;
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
int __real_get_tree_bdev_flags(struct fs_context *fc, fill_super_t fill_super,
			       unsigned int flags);
int __wrap_get_tree_bdev_flags(struct fs_context *fc, fill_super_t fill_super,
			       unsigned int flags);
int __real_get_tree_nodev(struct fs_context *fc, fill_super_t fill_super);
int __wrap_get_tree_nodev(struct fs_context *fc, fill_super_t fill_super);

/* Which page of the outer disk page `page` of the file is, or 0 for a hole: no file has page 0. */
static pgoff_t outer_page(struct shown *shown, pgoff_t page)
{
	sector_t block = shown->first + page;

	return bmap(file_inode(shown->file), &block) ? 0 : block;
}

/* Where page `page` of the outer file is on its disk, and how many from it on are there. */
static long outer_access(struct shown *shown, pgoff_t page, long count, enum dax_access_mode mode,
			 void **address, unsigned long *pfn)
{
	pgoff_t at = outer_page(shown, page);
	long there, together = 1;

	if (!at)
		return -EIO;
	there = dax_direct_access(shown->outer, shown->outer_first + at, count, mode, address,
				  pfn);
	if (there <= 0)
		return there ?: -EIO;
	/* Pages that follow each other in the file may be anywhere on the disk. */
	there = min(there, count);
	while (together < there && outer_page(shown, page + together) == at + together)
		together++;
	return together;
}

static long shown_direct_access(struct dax_device *dax, pgoff_t page, long count,
				enum dax_access_mode mode, void **address, unsigned long *pfn)
{
	struct shown *shown = dax_get_private(dax);
	void *at;
	long there;

	if (!shown)
		return -ENXIO;
	if (page >= shown->pages)
		return -ERANGE;
	count = min_t(long, count, shown->pages - page);
	there = shown->in_data ? pieces_access(&shown->pieces, shown->first + page, &at, pfn) :
				 outer_access(shown, page, count, mode, &at, pfn);
	if (there <= 0)
		return there ?: -EIO;
	there = min(there, count);
	/* None goes to anybody that was not checked: a read is told of fewer when one is wrong. */
	if (shown->checked)
		there = checked_pages(shown->checked, page, at, there);
	if (there > 0 && address)
		*address = at;
	return there;
}

/*
 * What the inner file system says of a part of a file that begins at iter->pos, made shorter so
 * that all of it is pages of the host's, or all of it holes of the outer file: holes of this file
 * too then. The callers go on where it ends.
 *
 * Behind dm-verity a hole is zeros only when the disk's hashes say that zeros belong there. One
 * that is not stays as it was said, and who asks for its page gets an error, as of any wrong page.
 */
void hosted_loop_holes(struct iomap_iter *iter)
{
	struct super_block *sb = iter->inode->i_sb;
	struct iomap *map = &iter->iomap;
	struct shown *shown = NULL, *one;
	loff_t start = round_down(iter->pos, PAGE_SIZE), at, end;
	pgoff_t first, page;
	bool hole;
	long right;

	if ((sb->s_magic != EXT4_SUPER_MAGIC && sb->s_magic != EROFS_SUPER_MAGIC_V1) ||
	    map->type != IOMAP_MAPPED)
		return;
	/* A file system on a disk that is a file of the host has its pages from that disk. */
	if (sb->s_bdev && blk_queue_dax(sb->s_bdev->bd_disk->queue))
		return;
	/* It stays while the file system is mounted, as it is during the call. */
	spin_lock(&shown_lock);
	list_for_each_entry(one, &all_shown, list)
		if (one->dax == map->dax_dev)
			shown = one;
	spin_unlock(&shown_lock);
	/* The host itself shows zeros for a hole in a file of its own. */
	if (!shown || shown->in_data)
		return;
	first = (map->addr + (start - map->offset)) >> PAGE_SHIFT;
	page = first;
	hole = !outer_page(shown, page);
	end = min_t(loff_t, map->offset + map->length, iter->pos + iter->len);
	for (at = start + PAGE_SIZE; at < end; at += PAGE_SIZE)
		if (!outer_page(shown, ++page) != hole)
			break;
	if (hole && shown->checked) {
		right = checked_pages(shown->checked, first, NULL, (at - start) >> PAGE_SHIFT);
		if (right > 0)
			at = start + ((loff_t)right << PAGE_SHIFT);
		else
			hole = false;
	}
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
	if (shown->in_data) {
		pieces_end(&shown->pieces);
		hosted_host->file_close(shown->pieces.open);
		allow_write_access(shown->file);
	}
	if (shown->checked)
		checked_close(shown->checked);
	fput(shown->file);
	kfree(shown);
}

/* Takes the one that is `dax`, or that `bdev` has, off the list. */
static struct shown *shown_take(struct dax_device *dax, struct block_device *bdev)
{
	struct shown *shown;

	spin_lock(&shown_lock);
	list_for_each_entry(shown, &all_shown, list) {
		if (dax ? shown->dax != dax : shown->bdev != bdev)
			continue;
		list_del(&shown->list);
		spin_unlock(&shown_lock);
		return shown;
	}
	spin_unlock(&shown_lock);
	return NULL;
}

/* The file behind the loop device `bdev`, opened again, and the byte the device begins at. */
static struct file *loop_file(struct block_device *bdev, loff_t *offset)
{
	void *loop = bdev->bd_disk->private_data;
	struct file *file = NULL, *own;

	if (MAJOR(bdev->bd_dev) != LOOP_MAJOR || bdev_is_partition(bdev))
		return NULL;
	mutex_lock(loop + LOOP_MUTEX);
	if (*(int *)(loop + LOOP_STATE) == LOOP_IS_BOUND) {
		file = get_file(*(struct file **)(loop + LOOP_FILE));
		*offset = *(loff_t *)(loop + LOOP_FILE_OFFSET);
	}
	mutex_unlock(loop + LOOP_MUTEX);
	if (!file)
		return NULL;
	/* Who opened that one may have asked for reads past the cache, of whole blocks alone. */
	own = dentry_open(&file->f_path, O_RDONLY | O_LARGEFILE, file->f_cred);
	fput(file);
	return IS_ERR(own) ? NULL : own;
}

/*
 * Whether `file` is one of an EROFS on one disk that has the disk's own pages: the EROFS says where
 * they are, and none of them changes.
 */
static bool file_is_outer(struct file *file)
{
	struct inode *inode = file_inode(file);
	struct super_block *sb = inode->i_sb;

	return S_ISREG(inode->i_mode) && IS_DAX(inode) && sb->s_magic == EROFS_SUPER_MAGIC_V1 &&
	       sb->s_bdev && sb->s_blocksize == PAGE_SIZE && !EROFS_SB(sb)->devs->extra_devices;
}

/*
 * Whether the file system whose first byte is byte `offset` of `file`, an EROFS or an ext4, can
 * have its files' pages from a device: it has to say itself.
 */
static bool can_show(struct file *file, loff_t offset, bool erofs, const char **why)
{
	union {
		struct erofs_super_block erofs;
		struct ext4_super_block ext4;
	} *super = kmalloc(sizeof(*super), GFP_KERNEL);
	bool can = false, there;

	BUILD_BUG_ON(EROFS_SUPER_OFFSET != SZ_1K);
	*why = "its first bytes could not be read";
	if (!super)
		return false;
	offset += SZ_1K;
	if (kernel_read(file, super, sizeof(*super), &offset) == sizeof(*super)) {
		there = erofs ? super->erofs.magic == cpu_to_le32(EROFS_SUPER_MAGIC_V1) :
				super->ext4.s_magic == cpu_to_le16(EXT4_SUPER_MAGIC);
		if (erofs)
			can = super->erofs.blkszbits == PAGE_SHIFT;
		else
			can = le32_to_cpu(super->ext4.s_log_block_size) ==
				      PAGE_SHIFT - EXT4_MIN_BLOCK_LOG_SIZE &&
			      !(super->ext4.s_feature_incompat &
				cpu_to_le32(EXT4_FEATURE_INCOMPAT_INLINE_DATA));
		can = can && there;
		*why = there ? "its blocks are not pages, or it keeps small files inside its own records" :
			       "it does not begin where its mount says";
	}
	kfree(super);
	return can;
}

/* Says that what is read of the file system in `file` is in memory twice, and why. */
static void say_twice(struct file *file, const char *why)
{
	pr_warn("%pD4, on %s, is in memory twice: %s\n", file,
		file_inode(file)->i_sb->s_type->name, why);
}

/* Has the pages of the outer file be there for `shown`, from the kind of file it is. */
static bool shown_find(struct shown *shown, const char **why)
{
	struct file *file = shown->file;
	loff_t end = (loff_t)(shown->first + shown->pages) << PAGE_SHIFT;
	u64 start = 0;
	long open;

	if (file_is_outer(file)) {
		*why = "the disk of the file it is in does not have the host's pages";
		shown->outer = __real_fs_dax_get_by_bdev(file_inode(file)->i_sb->s_bdev, &start,
							 NULL, NULL);
		shown->outer_first = start >> PAGE_SHIFT;
		return shown->outer;
	}
	if (!hosted_data_file(file)) {
		*why = "the file it is in is compressed, or on no disk of the host's pages";
		return false;
	}
	*why = "this host shows no files";
	if (!places_exist())
		return false;
	*why = "the file it is in may be written";
	if (deny_write_access(file))
		return false;
	open = hosted_data_open_shown(file, end, why);
	if (open < 0) {
		allow_write_access(file);
		return false;
	}
	pieces_start(&shown->pieces, open, shown->first + shown->pages, "a file of /data");
	shown->in_data = true;
	return true;
}

/*
 * Has the pages of `bdev`, or of `file` with `bdev` NULL, shown to who mounts it, if they are the
 * host's. The file system begins at byte `begins` of that, and counts its pages from there itself.
 * NULL when they are not the host's, with why in `why`, which is NULL when the log says it already.
 */
static struct shown *shown_make(struct block_device *bdev, struct file *file, loff_t begins,
				bool erofs, const char **why)
{
	struct block_device *behind = bdev;
	loff_t offset = 0, bytes;
	struct shown *shown;

	*why = "there is no memory";
	shown = kzalloc(sizeof(*shown), GFP_KERNEL);
	if (!shown)
		return NULL;
	shown->bdev = bdev;
	if (bdev) {
		shown->checked = checked_open(bdev, &behind, why);
		if (IS_ERR(shown->checked)) {
			kfree(shown);
			return NULL;
		}
		*why = "it is on a disk that is no file";
		shown->file = loop_file(behind, &offset);
		bytes = bdev_nr_bytes(bdev);
	} else {
		/* An opened file of its own, as loop_file() has it. */
		shown->file = dentry_open(&file->f_path, O_RDONLY | O_LARGEFILE, file->f_cred);
		if (IS_ERR(shown->file))
			shown->file = NULL;
		*why = "the file it is in could not be opened again";
		bytes = round_down(i_size_read(file_inode(file)), PAGE_SIZE);
	}
	if (!shown->file) {
		if (shown->checked)
			checked_close(shown->checked);
		kfree(shown);
		return NULL;
	}
	shown->first = offset >> PAGE_SHIFT;
	shown->pages = bytes >> PAGE_SHIFT;
	*why = "it does not begin and end at pages of the file it is in";
	/* The bytes after a file's last whole page may be beside what the file system keeps. */
	if (!bytes || !PAGE_ALIGNED(offset) || !PAGE_ALIGNED(bytes) ||
	    offset + bytes > round_down(i_size_read(file_inode(shown->file)), PAGE_SIZE) ||
	    !can_show(shown->file, offset + begins, erofs, why) || !shown_find(shown, why))
		goto free;
	*why = "there is no memory";
	shown->dax = alloc_dax(shown, &shown_operations);
	if (IS_ERR(shown->dax)) {
		shown->dax = NULL;
		goto free;
	}
	spin_lock(&shown_lock);
	list_add(&shown->list, &all_shown);
	spin_unlock(&shown_lock);
	return shown;
free:
	say_twice(shown->file, *why);
	*why = NULL;
	shown_free(shown);
	return NULL;
}

/* What each file system fills a super block with, always the same: learnt as it first mounts. */
static fill_super_t ext4_fill;
static fill_super_t erofs_fill;

/* Says of a mount that the kernel keeps pages of its files in memory of its own, and why. */
static void say_kept(struct fs_context *fc, const char *what, const char *why)
{
	if (!why)
		return;
	pr_info("the kernel keeps a copy of what is read of %s in the %s of %s: %s\n", what,
		fc->fs_type->name, fc->source ?: "no name", why);
}

/*
 * Mounts an ext4 for the first time, whose disk is open by now. When the disk's pages are the
 * host's, it is mounted as if its options had said to use them.
 */
static int fill_ext4(struct super_block *sb, struct fs_context *fc)
{
	const char *why = "its options do not ask for the host's pages";
	struct shown *shown = NULL;
	bool made;
	int error = 0;

	if (!blk_queue_dax(sb->s_bdev->bd_disk->queue))
		shown = shown_make(sb->s_bdev, NULL, 0, false, &why);
	made = shown;
	if (made)
		error = vfs_parse_fs_string(fc, "dax", "always");
	if (!error) {
		current->thread.fills_read_only = bdev_read_only(sb->s_bdev);
		error = READ_ONCE(ext4_fill)(sb, fc);
		current->thread.fills_read_only = false;
	}
	/* Who mounted it gave it back already if it had taken it. */
	if (made && error) {
		shown = shown_take(NULL, sb->s_bdev);
		if (shown)
			shown_free(shown);
	}
	if (!error && !(EXT4_SB(sb)->s_mount_opt & EXT4_MOUNT_DAX_ALWAYS))
		say_kept(fc, "the files", made ? "it does not take the host's pages" : why);
	return error;
}

/*
 * As fill_ext4(), an EROFS, on a disk or in a file that is mounted itself. One in a file is not
 * asked for a disk's pages, so they are put where it looks for them. Either way it gives them back
 * as its mount ends, or fails. Its options may say where in the disk or the file it begins
 * (fsoffset), as Android's do for one in an APEX.
 */
static int fill_erofs(struct super_block *sb, struct fs_context *fc)
{
	const char *why = "its options do not ask for the host's pages";
	struct erofs_sb_info *sbi = EROFS_SB(sb);
	struct shown *shown = NULL;
	bool made;
	int error;

	if (sbi->opt.mount_opt & EROFS_MOUNT_DAX_NEVER)
		why = "its options ask for that";
	else if (!sb->s_bdev && sbi->dif0.file)
		shown = shown_make(NULL, sbi->dif0.file, sbi->dif0.fsoff, true, &why);
	else if (sb->s_bdev && !blk_queue_dax(sb->s_bdev->bd_disk->queue))
		shown = shown_make(sb->s_bdev, NULL, sbi->dif0.fsoff, true, &why);
	made = shown;
	if (made) {
		sbi->opt.mount_opt |= EROFS_MOUNT_DAX_ALWAYS;
		if (!sb->s_bdev)
			sbi->dif0.dax_dev = shown->dax;
	}
	error = READ_ONCE(erofs_fill)(sb, fc);
	if (error) {
		/* Not taken yet: nobody else gives it back. */
		if (made && !sbi->dif0.dax_dev) {
			shown = shown_take(NULL, sb->s_bdev);
			if (shown)
				shown_free(shown);
		}
		return error;
	}
	if (!(sbi->opt.mount_opt & EROFS_MOUNT_DAX_ALWAYS))
		say_kept(fc, "the files", made ? "it does not take the host's pages" : why);
	/* Not available_compr_algs, which has LZ4 for each EROFS that names no algorithms. */
	else if (erofs_sb_has_compr_cfgs(sbi) || erofs_sb_has_zero_padding(sbi))
		say_kept(fc, "the compressed files", "the host has no pages of what they hold");
	return 0;
}

/* Every file system on one disk is mounted through one of these (--wrap in the Makefile). */
int __wrap_get_tree_bdev(struct fs_context *fc, fill_super_t fill_super)
{
	if (strcmp(fc->fs_type->name, "ext4"))
		return __real_get_tree_bdev(fc, fill_super);
	if (!(fc->sb_flags & SB_RDONLY))
		return hosted_ext4_tree(fc, fill_super, __real_get_tree_bdev);
	WRITE_ONCE(ext4_fill, fill_super);
	return hosted_ext4_tree(fc, fill_ext4, __real_get_tree_bdev);
}

#ifdef CONFIG_OVERLAY_FS
/* fs/overlayfs/overlayfs.h, which is made for overlayfs's own files alone. What the first answers is unused. */
unsigned int ovl_path_realdata(struct dentry *dentry, struct path *path);
const struct cred *ovl_override_creds(struct super_block *sb);

/*
 * A file of an overlayfs is a file of one of its layers, and an EROFS is mounted from no file system that
 * lies on another one. It does not even ask for a file system then, since overlayfs reads no pages of its own.
 * So it gets the layer's own file, opened as overlayfs opens it itself, for who made the overlayfs, once who
 * mounts the EROFS could open the file of the overlayfs. NULL leaves any other file to the EROFS, and a layer
 * that lies on another file system itself.
 */
static struct file *open_in_layer(const char *source)
{
	struct file *file, *own = NULL;
	const struct cred *before;
	struct path path = {};

	file = filp_open(source, O_RDONLY | O_LARGEFILE, 0);
	if (IS_ERR(file))
		return NULL;
	if (S_ISREG(file_inode(file)->i_mode) && file_inode(file)->i_sb->s_magic == OVERLAYFS_SUPER_MAGIC) {
		ovl_path_realdata(file->f_path.dentry, &path);
		if (path.dentry && !path.dentry->d_sb->s_stack_depth) {
			before = ovl_override_creds(file_inode(file)->i_sb);
			own = dentry_open(&path, O_RDONLY | O_LARGEFILE, current_cred());
			revert_creds(before);
		}
	}
	fput(file);
	return own;
}
#else
static struct file *open_in_layer(const char *source)
{
	return NULL;
}
#endif

int __wrap_get_tree_bdev_flags(struct fs_context *fc, fill_super_t fill_super, unsigned int flags)
{
	struct erofs_sb_info *sbi;
	struct file *own;
	int error;

	if (strcmp(fc->fs_type->name, "erofs"))
		return __real_get_tree_bdev_flags(fc, fill_super, flags);
	WRITE_ONCE(erofs_fill, fill_super);
	error = __real_get_tree_bdev_flags(fc, fill_erofs, flags);
	/* What is no disk is a file, which the EROFS opens itself after this. */
	if (error != -ENOTBLK || !IS_ENABLED(CONFIG_EROFS_FS_BACKED_BY_FILE) || !fc->source)
		return error;
	own = open_in_layer(fc->source);
	if (IS_ERR(own))
		return PTR_ERR(own);
	if (!own)
		return error;
	sbi = fc->s_fs_info;
	sbi->dif0.file = own;
	return __real_get_tree_nodev(fc, fill_erofs);
}

/* An EROFS that is mounted from a file. */
int __wrap_get_tree_nodev(struct fs_context *fc, fill_super_t fill_super)
{
	if (strcmp(fc->fs_type->name, "erofs"))
		return __real_get_tree_nodev(fc, fill_super);
	WRITE_ONCE(erofs_fill, fill_super);
	return __real_get_tree_nodev(fc, fill_erofs);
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

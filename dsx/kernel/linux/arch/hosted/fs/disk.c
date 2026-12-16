// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Disks that are files of the host.
 *
 * Each is a file in one of the folders the host shares, named on the kernel's command line:
 *
 *   hosted_disk=<name>=<folder>/<path of the file in it>
 *
 * and is the block device <name>, to be read only. What a file system reads to know its files goes through the
 * kernel's cache, as for any disk. The files themselves need not: the disk gives a file system
 * that asks (DAX) the host's own pages of the file, so a program that maps or reads one uses
 * the one copy that the host's cache has, as with the files of a shared folder.
 *
 * The host shows the pages 64 KiB at a time, when the first of them is asked for, and they stay
 * shown: nobody says when the last use of one is over, and the memory is the host's cache, which
 * it takes back without asking. What stays is the records of the pages.
 *
 * A disk the guest may write is named with hosted_disk_writable= in the same way. It has no DAX:
 * what is written goes to the host's file, and has reached the host's disk when a flush returns.
 * What the guest says it has no use for any more (a discard) is zeros then, and takes no room on
 * the host's disk.
 */

#define pr_fmt(fmt) "hosted_disk: " fmt

#include <linux/bio.h>
#include <linux/blkdev.h>
#include <linux/dax.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/mutex.h>
#include <linux/platform_device.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/xarray.h>

#include <asm/host.h>

#include "places.h"

struct disk {
	/* The host's number for the open file, and how many whole pages the file has. */
	unsigned long open;
	unsigned long pages;
	/* The place of each piece that is shown, by the piece's number in the file. */
	struct xarray pieces;
	struct mutex showing;
};

/* Has the host show piece `number`, and returns its place, or an error. */
static long piece_show(struct disk *disk, unsigned long number)
{
	long place = place_take();
	long shown;
	int error;

	if (place < 0)
		return place;
	shown = hosted_host->file_show(disk->open, (unsigned long)disk, number << PIECE_SHIFT,
				       place_at(place), false);
	if (shown <= 0) {
		place_give(place);
		return shown ?: -EIO;
	}
	error = -EIO;
	/* Less than the file had when the kernel started: somebody else made it shorter. */
	if (shown >> PAGE_SHIFT >= min(PIECE_PAGES, disk->pages - number * PIECE_PAGES))
		error = xa_err(xa_store(&disk->pieces, number, xa_mk_value(place), GFP_NOFS));
	if (error) {
		hosted_host->file_hide(place_at(place));
		place_give(place);
		return error;
	}
	return place;
}

static long piece_place(struct disk *disk, unsigned long number)
{
	void *entry = xa_load(&disk->pieces, number);
	long place;

	if (entry)
		return xa_to_value(entry);
	mutex_lock(&disk->showing);
	entry = xa_load(&disk->pieces, number);
	place = entry ? xa_to_value(entry) : piece_show(disk, number);
	mutex_unlock(&disk->showing);
	return place;
}

static long disk_direct_access(struct dax_device *dax, pgoff_t page, long count,
			       enum dax_access_mode mode, void **address, unsigned long *pfn)
{
	struct disk *disk = dax_get_private(dax);
	unsigned long within = page % PIECE_PAGES;
	unsigned long at;
	long place;

	if (!disk)
		return -ENXIO;
	if (page >= disk->pages)
		return -ERANGE;
	place = piece_place(disk, page / PIECE_PAGES);
	if (place < 0)
		return place;
	at = place_at(place) + (within << PAGE_SHIFT);
	if (address)
		*address = __va(at);
	if (pfn)
		*pfn = at >> PAGE_SHIFT;
	return min(PIECE_PAGES - within, disk->pages - page);
}

static int disk_zero_page_range(struct dax_device *dax, pgoff_t page, size_t count)
{
	return -EROFS;
}

static const struct dax_operations disk_dax_operations = {
	.direct_access		= disk_direct_access,
	.zero_page_range	= disk_zero_page_range,
};

/* Moves the bytes of `bio` between its pages and the disk's file. Returns an error or 0. */
static int disk_transfer(struct disk *disk, struct bio *bio, bool write)
{
	unsigned long at = bio->bi_iter.bi_sector << SECTOR_SHIFT;
	struct bvec_iter iter;
	struct bio_vec part;

	bio_for_each_bvec(part, bio, iter) {
		char *bytes = bvec_virt(&part);
		long moved;

		if (write)
			moved = hosted_host->file_write(disk->open, at, bytes, part.bv_len);
		else
			moved = hosted_host->file_read(disk->open, at, bytes, part.bv_len);
		if (moved != part.bv_len)
			return moved < 0 ? moved : -EIO;
		at += part.bv_len;
	}
	return 0;
}

/* Does what `bio` asks of the disk's file. Returns an error or 0. */
static int disk_change(struct disk *disk, struct bio *bio)
{
	if (bio_op(bio) == REQ_OP_WRITE)
		return disk_transfer(disk, bio, true);
	if (!bio->bi_iter.bi_size)
		return 0;
	return hosted_host->file_clear(disk->open, bio->bi_iter.bi_sector << SECTOR_SHIFT,
				       bio->bi_iter.bi_size);
}

static void disk_submit(struct bio *bio)
{
	struct disk *disk = bio->bi_bdev->bd_disk->private_data;
	int error = 0;

	switch (bio_op(bio)) {
	case REQ_OP_READ:
		error = disk_transfer(disk, bio, false);
		break;
	case REQ_OP_WRITE:
	case REQ_OP_DISCARD:
	case REQ_OP_WRITE_ZEROES:
		/* What was written before this is to be on the disk first, when it says so. */
		if (bio->bi_opf & REQ_PREFLUSH)
			error = hosted_host->file_sync(disk->open);
		if (!error)
			error = disk_change(disk, bio);
		if (!error && (bio->bi_opf & REQ_FUA))
			error = hosted_host->file_sync(disk->open);
		break;
	default:
		error = -EOPNOTSUPP;
	}
	/* A host's disk that is full is told as that, and not as a broken one. */
	bio->bi_status = errno_to_blk_status(error);
	bio_endio(bio);
}

static const struct block_device_operations disk_operations = {
	.submit_bio	= disk_submit,
};

/* Opens the file that `path` names: a folder, a '/' and the file's path in it. */
static int __init file_find(const char *path, unsigned long how, struct hosted_about *about,
			    unsigned long *open)
{
	const char *inside = strchr(path, '/');
	long answer;

	if (!inside)
		return -EINVAL;
	answer = hosted_host->folder_find(path, inside - path);
	if (answer < 0)
		return answer;
	answer = hosted_host->file_open(answer, inside, strlen(inside), how, about, open);
	if (answer)
		return answer;
	if (about->kind != HOSTED_FILE || about->size < PAGE_SIZE) {
		hosted_host->file_close(*open);
		return -EINVAL;
	}
	return 0;
}

static int __init disk_add(struct device *parent, const char *name, const char *path,
			   bool writable)
{
	struct queue_limits limits = {
		.physical_block_size	= PAGE_SIZE,
		.features		= BLK_FEAT_SYNCHRONOUS,
	};
	struct dax_device *dax = NULL;
	struct hosted_about about;
	struct gendisk *gendisk;
	struct disk *disk;
	int error;

	disk = kzalloc(sizeof(*disk), GFP_KERNEL);
	if (!disk)
		return -ENOMEM;
	xa_init(&disk->pieces);
	mutex_init(&disk->showing);
	error = file_find(path, writable ? HOSTED_READ | HOSTED_WRITE : HOSTED_READ, &about,
			  &disk->open);
	if (error)
		goto free;
	disk->pages = about.size >> PAGE_SHIFT;
	if (writable) {
		limits.features |= BLK_FEAT_WRITE_CACHE | BLK_FEAT_FUA;
		limits.max_hw_discard_sectors = UINT_MAX >> SECTOR_SHIFT;
		limits.max_write_zeroes_sectors = UINT_MAX >> SECTOR_SHIFT;
		/* A file system need not tell of less: a host may keep the room of it. */
		limits.discard_granularity = SZ_64K;
	} else if (places_exist()) {
		dax = alloc_dax(disk, &disk_dax_operations);
		if (IS_ERR(dax)) {
			error = PTR_ERR(dax);
			goto close;
		}
		limits.features |= BLK_FEAT_DAX;
	}
	gendisk = blk_alloc_disk(&limits, NUMA_NO_NODE);
	if (IS_ERR(gendisk)) {
		error = PTR_ERR(gendisk);
		goto undax;
	}
	gendisk->fops = &disk_operations;
	gendisk->private_data = disk;
	strscpy(gendisk->disk_name, name, DISK_NAME_LEN);
	/* What is left after the last whole page is no part of the disk. */
	set_capacity(gendisk, disk->pages << (PAGE_SHIFT - SECTOR_SHIFT));
	set_disk_ro(gendisk, !writable);
	if (dax) {
		error = dax_add_host(dax, gendisk);
		if (error)
			goto put;
	}
	error = device_add_disk(parent, gendisk, NULL);
	if (!error)
		return 0;
	if (dax)
		dax_remove_host(gendisk);
put:
	put_disk(gendisk);
undax:
	if (dax) {
		kill_dax(dax);
		put_dax(dax);
	}
close:
	hosted_host->file_close(disk->open);
free:
	kfree(disk);
	return error;
}

/* What the command line asks for. It is kept as long as the kernel runs. */
#define MOST_DISKS	32
static struct {
	char *text;
	bool writable;
} asked[MOST_DISKS] __initdata;
static unsigned int asked_count __initdata;

static void __init ask(char *text, bool writable)
{
	if (asked_count == MOST_DISKS) {
		pr_err("%s: there are %u disks already\n", text, MOST_DISKS);
		return;
	}
	asked[asked_count].text = text;
	asked[asked_count++].writable = writable;
}

static int __init disk_ask(char *text)
{
	ask(text, false);
	return 1;
}
__setup("hosted_disk=", disk_ask);

static int __init writable_ask(char *text)
{
	ask(text, true);
	return 1;
}
__setup("hosted_disk_writable=", writable_ask);

static int __init disks_init(void)
{
	struct platform_device *parent;
	unsigned int number;

	if (!asked_count)
		return 0;
	/* The device all of them are under: a guest can tell the host's disks by it. */
	parent = platform_device_register_simple("hosted", PLATFORM_DEVID_NONE, NULL, 0);
	if (IS_ERR(parent))
		return PTR_ERR(parent);
	for (number = 0; number < asked_count; number++) {
		char *path = asked[number].text;
		char *name = strsep(&path, "=");
		int error = -EINVAL;

		if (path && *name && strlen(name) < DISK_NAME_LEN && !strchr(name, '/'))
			error = disk_add(&parent->dev, name, path, asked[number].writable);
		if (error)
			pr_err("%s: no disk of %s: %d\n", name, path ?: "nothing", error);
	}
	return 0;
}
device_initcall(disks_init);

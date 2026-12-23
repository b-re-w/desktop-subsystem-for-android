// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Pages of a dm-verity disk that are used where they are.
 *
 * dm-verity checks what is read through its disk, as it is read into memory of the kernel's. A
 * file system that uses the host's own pages of the file behind the disk (loop.c) reads nothing
 * through it, so each page is checked here, against the same tree of hashes and by dm-verity's own
 * functions, before it is given to anybody for the first time. It is not checked again after
 * that, as dm-verity itself does with its option check_at_most_once: nobody in the guest can
 * write the file while its pages are used.
 *
 * What is to happen when a page is wrong is the disk's to say (an error, or a restart), and it
 * finds that out for itself: the page is read through it.
 */

#include <linux/bitmap.h>
#include <linux/blkdev.h>
#include <linux/device-mapper.h>
#include <linux/err.h>
#include <linux/kconfig.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>

#include <../drivers/md/dm-core.h>
#include <../drivers/md/dm-verity.h>
#include <../drivers/md/dm-verity-fec.h>

#include <asm/host.h>

#include "checked.h"

struct checked {
	struct block_device *bdev;
	struct mapped_device *md;
	pgoff_t pages;
	/* A bit for each page that was right. */
	unsigned long good[];
};

/* What the disk checks with, when dm-verity alone makes it up. The caller holds `table`. */
static struct dm_verity *verity_of(struct dm_table *table, struct block_device *bdev)
{
	struct dm_target *target = table ? dm_table_find_target(table, 0) : NULL;
	struct dm_verity *verity;

	if (!target || !dm_is_verity_target(target) || target->begin ||
	    target->len != bdev_nr_sectors(bdev))
		return NULL;
	verity = target->private;
	return verity->data_dev_block_bits == PAGE_SHIFT ? verity : NULL;
}

struct checked *checked_open(struct block_device *bdev, struct block_device **behind,
			     const char **why)
{
	struct mapped_device *md;
	struct dm_verity *verity;
	struct checked *checked;
	pgoff_t pages = bdev_nr_bytes(bdev) >> PAGE_SHIFT;
	int held;

	if (!IS_BUILTIN(CONFIG_DM_VERITY))
		return NULL;
	md = dm_get_md(bdev->bd_dev);
	if (!md)
		return NULL;
	verity = verity_of(dm_get_live_table(md, &held), bdev);
	if (verity)
		*behind = verity->data_dev->bdev;
	dm_put_live_table(md, held);
	if (!verity) {
		dm_put(md);
		*why = "the disk is one of the device mapper's, and not dm-verity's in blocks of a page";
		return ERR_PTR(-EOPNOTSUPP);
	}
	checked = kvzalloc(struct_size(checked, good, BITS_TO_LONGS(pages)), GFP_KERNEL);
	if (!checked) {
		dm_put(md);
		*why = "there is no memory";
		return ERR_PTR(-ENOMEM);
	}
	checked->bdev = bdev;
	checked->md = md;
	checked->pages = pages;
	return checked;
}

void checked_close(struct checked *checked)
{
	dm_put(checked->md);
	kvfree(checked);
}

/*
 * What dm-verity keeps for a read it checks, and behind it the read, which it looks for there: it
 * has none here, but one that names the disk.
 */
static struct dm_verity_io *io_make(struct dm_verity *verity)
{
	unsigned int size = verity->ti->per_io_data_size;
	struct dm_verity_io *io = kzalloc(size + sizeof(struct dm_target_io), GFP_KERNEL);
	struct dm_target_io *read;

	if (!io)
		return NULL;
	io->v = verity;
	read = (void *)io + size;
	read->magic = DM_TIO_MAGIC;
	read->ti = verity->ti;
	bio_init(&read->clone, verity->data_dev->bdev, NULL, 0, REQ_OP_READ);
	return io;
}

/* Whether page `page` of the disk is as it is in `bytes`, 1, or not, 0, or an error. */
static int page_right(struct checked *checked, pgoff_t page, const void *bytes)
{
	u8 wanted[HASH_MAX_DIGESTSIZE], found[HASH_MAX_DIGESTSIZE];
	struct dm_verity *verity;
	struct dm_verity_io *io;
	bool zeros;
	int answer = -EIO;
	int held;

	/* The table, and what its target keeps, stays as it is while this is held. */
	verity = verity_of(dm_get_live_table(checked->md, &held), checked->bdev);
	if (!verity || page >= verity->data_blocks)
		goto put;
	answer = -ENOMEM;
	io = io_make(verity);
	if (!io)
		goto put;
	answer = verity_hash_for_block(verity, io, page, wanted, &zeros);
	if (!answer && zeros) {
		/* The disk says so of a block without reading it. */
		answer = !memchr_inv(bytes, 0, PAGE_SIZE);
	} else if (!answer) {
		answer = verity_hash(verity, io, bytes, PAGE_SIZE, found);
		if (!answer)
			answer = !memcmp(wanted, found, verity->digest_size);
	}
	verity_fec_finish_io(io);
	bio_uninit(&((struct dm_target_io *)((void *)io + verity->ti->per_io_data_size))->clone);
	kfree(io);
put:
	dm_put_live_table(checked->md, held);
	return answer;
}

/* A page at `address` that is not right: has the disk read it, and do what it does then. */
static int page_wrong(struct checked *checked, pgoff_t page, const void *bytes)
{
	void *read = (void *)__get_free_page(GFP_KERNEL);
	int error;

	if (!read)
		return -ENOMEM;
	error = bdev_rw_virt(checked->bdev, (sector_t)page << (PAGE_SHIFT - SECTOR_SHIFT), read,
			     PAGE_SIZE, REQ_OP_READ);
	/* A disk that only tells of a wrong page gives it all the same. */
	if (!error && memcmp(read, bytes, PAGE_SIZE))
		error = -EIO;
	free_page((unsigned long)read);
	return error;
}

long checked_pages(struct checked *checked, pgoff_t page, void *address, long count)
{
	unsigned int flags;
	void *bytes;
	long done;
	int answer = 0;

	count = min_t(long, count, checked->pages - page);
	if (find_next_zero_bit(checked->good, page + count, page) == page + count)
		return count;
	/* The one who waits may be freeing memory, or hold a page of a file. */
	flags = memalloc_nofs_save();
	bytes = (void *)__get_free_page(GFP_KERNEL);
	for (done = 0; bytes && done < count; done++) {
		if (test_bit(page + done, checked->good))
			continue;
		/* What the host cannot read of its file is no reason for the kernel to end. */
		if (hosted_try_copy(bytes, address + done * PAGE_SIZE, PAGE_SIZE)) {
			answer = -EIO;
			break;
		}
		answer = page_right(checked, page + done, bytes);
		if (!answer)
			answer = page_wrong(checked, page + done, bytes) ?: 1;
		if (answer < 0)
			break;
		set_bit(page + done, checked->good);
	}
	/* The kernel read them only for this. */
	if (done)
		hosted_host->file_rest(__pa(address), done * PAGE_SIZE);
	if (!bytes)
		answer = -ENOMEM;
	free_page((unsigned long)bytes);
	memalloc_nofs_restore(flags);
	return done ?: answer;
}

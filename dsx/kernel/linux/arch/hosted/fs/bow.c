// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the kernel's own dm-bow does, asked without a change of it.
 *
 * Android lays dm-bow under the ext4 of /data for the first starts after an update. It has no function
 * another part of the kernel could call. What it does it says in its file `bow/state` in the disk's
 * folder of /sys, which is read here as a program would read it.
 */

#include <linux/blkdev.h>
#include <linux/device-mapper.h>
#include <linux/err.h>
#include <linux/kernfs.h>
#include <linux/kobject.h>
#include <linux/string.h>
#include <linux/sysfs.h>

#include <../drivers/md/dm-core.h>

#include "bow.h"

/*
 * The disk under the dm-bow that is all of `bdev`, or NULL. Whoever asks has a file system on `bdev`,
 * which keeps dm-bow and what is under it there.
 */
static struct block_device *bow_disk(struct block_device *bdev)
{
	struct block_device *under = NULL;
	struct mapped_device *md = dm_get_md(bdev->bd_dev);
	struct dm_target *target;
	struct dm_table *table;
	int held;

	if (!md)
		return NULL;
	table = dm_get_live_table(md, &held);
	target = table ? dm_table_find_target(table, 0) : NULL;
	/* The first thing dm-bow has of its own is the disk it was given, which it shows as it is. */
	if (target && !target->begin && !strcmp(target->type->name, "bow"))
		under = (*(struct dm_dev **)target->private)->bdev;
	dm_put_live_table(md, held);
	dm_put(md);
	return under;
}

struct block_device *hosted_bow_under(struct block_device *bdev)
{
	return bow_disk(bdev) ?: bdev;
}

int hosted_bow_state(struct block_device *bdev)
{
	struct kernfs_node *node;
	struct attribute **one;
	struct kobject *bow;
	char said[16] = "";
	int state = -ENODEV;

	if (!bow_disk(bdev))
		return -ENODEV;
	node = kernfs_find_and_get(disk_to_dev(bdev->bd_disk)->kobj.sd, "bow");
	if (!node)
		return -ENODEV;
	bow = node->priv;
	for (one = bow->ktype->default_groups[0]->attrs; *one; one++) {
		if (strcmp((*one)->name, "state"))
			continue;
		if (bow->ktype->sysfs_ops->show(bow, *one, said) <= 0 || kstrtoint(said, 10, &state))
			state = -EIO;
		break;
	}
	kernfs_put(node);
	return state;
}

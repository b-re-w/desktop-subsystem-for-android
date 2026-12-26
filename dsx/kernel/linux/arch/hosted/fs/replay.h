/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * An ext4 that was growing when the kernel ended (replay.c).
 */
#ifndef _HOSTED_REPLAY_H
#define _HOSTED_REPLAY_H

#include <linux/fs_context.h>
#include <linux/jbd2.h>
#include <linux/kconfig.h>

/*
 * Asked once `journal` was loaded. An error when its ext4 cannot go on from there: hosted_ext4_tree()
 * then mounts it again.
 */
#if IS_ENABLED(CONFIG_BLK_DEV_LOOP) && IS_ENABLED(CONFIG_EROFS_FS) && IS_ENABLED(CONFIG_EXT4_FS)
int hosted_ext4_replayed(journal_t *journal);
#else
/* Without those nobody mounts an ext4 through hosted_ext4_tree(). */
static inline int hosted_ext4_replayed(journal_t *journal)
{
	return 0;
}
#endif

typedef int (*fill_super_t)(struct super_block *sb, struct fs_context *fc);

/* Mounts the ext4 of `fc` with `tree` (get_tree_bdev()) and `fill`, a second time when it has to. */
int hosted_ext4_tree(struct fs_context *fc, fill_super_t fill,
		     int (*tree)(struct fs_context *fc, fill_super_t fill));

#endif

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * An ext4 that was growing when the kernel ended.
 *
 * ext4 reads how many groups of blocks it has, and what describes each, before it replays its
 * journal, and never looks again. When a crash left a growth in the journal, the replay changes both
 * under it, and that mount goes on with a superblock that has more groups than it knows: what lies in
 * the others is an error, and a search in the last one it knows runs past the end of its bitmap, where
 * a BUG_ON stops it. e2fsck replays the journal before a mount, but nothing says that somebody runs it.
 *
 * So the mount ends as soon as the replay changed how many groups there are, and is made once more from
 * what is on the disk by then.
 *
 * The crash may also come as the journal's blocks are written to their places, with the superblock there
 * and what describes the new groups not. ext4 then refuses to mount before it looks at the journal,
 * unless it is to be read only. So it is mounted read only as far as the replay, and then as asked.
 */

#define pr_fmt(fmt) "hosted_data: " fmt

#include <linux/bits.h>
#include <linux/compiler.h>
#include <linux/fs.h>
#include <linux/math.h>
#include <linux/string.h>

#include <../fs/ext4/ext4.h>

#include "replay.h"

/* Never leaves this file but through ext4 and get_tree_bdev(), which hand on any error. */
#define REPLAYED	1000

/* In s_iflags: this mount is to replay the journal and nothing else. The kernel uses the low bits. */
#define ONLY_REPLAY	BIT(62)

static_assert(REPLAYED <= MAX_ERRNO);

/* What ext4 fills a super block with, always the same. */
static fill_super_t ext4_fill;

int hosted_ext4_replayed(journal_t *journal)
{
	struct super_block *sb = journal->j_private;
	struct ext4_super_block *es;
	u64 blocks;

	if (!sb || strcmp(sb->s_type->name, "ext4"))
		return 0;
	if (sb->s_iflags & ONLY_REPLAY)
		return -REPLAYED;
	es = EXT4_SB(sb)->s_es;
	blocks = ext4_blocks_count(es) - le32_to_cpu(es->s_first_data_block);
	if (DIV_ROUND_UP_ULL(blocks, EXT4_BLOCKS_PER_GROUP(sb)) == EXT4_SB(sb)->s_groups_count)
		return 0;
	return -REPLAYED;
}

static int fill_replay(struct super_block *sb, struct fs_context *fc)
{
	int error;

	sb->s_iflags |= ONLY_REPLAY;
	error = READ_ONCE(ext4_fill)(sb, fc);
	/* An ext4 without a journal: there was nothing to replay. */
	return error ?: -EFSCORRUPTED;
}

int hosted_ext4_tree(struct fs_context *fc, fill_super_t fill,
		     int (*tree)(struct fs_context *fc, fill_super_t fill))
{
	int error = tree(fc, fill);

	if (error == -EFSCORRUPTED && !(fc->sb_flags & SB_RDONLY)) {
		WRITE_ONCE(ext4_fill, fill);
		fc->sb_flags |= SB_RDONLY;
		error = tree(fc, fill_replay);
		fc->sb_flags &= ~SB_RDONLY;
		if (error != -REPLAYED)
			return -EFSCORRUPTED;
	}
	if (error != -REPLAYED)
		return error;
	pr_info("the ext4 on %s was growing when the kernel ended: it is mounted again with what its journal held\n",
		fc->source ?: "no name");
	error = tree(fc, fill);
	return error == -REPLAYED ? -EFSCORRUPTED : error;
}

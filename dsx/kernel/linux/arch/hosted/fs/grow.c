// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The guest's data has the room of the host's volume, so the ext4 that keeps its names grows with
 * the volume while it is mounted: the host's file first, then the disk and its last part, then the
 * ext4, as resize2fs asks for it. The file is sparse, so what is added takes no room of the host's
 * until ext4 writes there. And what of a file the ext4 has blocks for, for who counts the room that
 * files take (data.c).
 */

#define pr_fmt(fmt) "hosted_data: " fmt

#include <linux/blkdev.h>
#include <linux/fs.h>

#include <../fs/ext4/ext4.h>
#include <../fs/ext4/ext4_extents.h>
#include <../fs/ext4/ext4_jbd2.h>

#include "grow.h"

int hosted_ext4_grow(struct super_block *sb, u64 bytes, bool full)
{
	struct ext4_sb_info *sbi = EXT4_SB(sb);
	ext4_group_t groups = sbi->s_groups_count;
	ext4_fsblk_t blocks;
	int error, second;

	if (sb_rdonly(sb))
		return 0;
	error = hosted_disk_grow(sb->s_bdev, bytes);
	if (error == -ENODEV)
		return 0;
	if (error < 0)
		return error;
	blocks = bdev_nr_bytes(sb->s_bdev) >> sb->s_blocksize_bits;
	if ((!error && !full) || blocks <= ext4_blocks_count(sbi->s_es))
		return 0;
	error = ext4_resize_begin(sb);
	if (error)
		return error;
	sb_start_write(sb);
	error = ext4_resize_fs(sb, blocks);
	if (sbi->s_journal) {
		ext4_fc_mark_ineligible(sb, EXT4_FC_REASON_RESIZE, NULL);
		jbd2_journal_lock_updates(sbi->s_journal);
		second = jbd2_journal_flush(sbi->s_journal, 0);
		jbd2_journal_unlock_updates(sbi->s_journal);
		error = error ?: second;
	}
	sb_end_write(sb);
	if (!error && groups < sbi->s_groups_count && ext4_has_group_desc_csum(sb) &&
	    test_opt(sb, INIT_INODE_TABLE))
		error = ext4_register_li_request(sb, groups);
	second = ext4_resize_end(sb, true);
	return error ?: second ?: 1;
}

u64 hosted_ext4_lacks(struct inode *inode, loff_t pos, loff_t length)
{
	unsigned int bits = inode->i_blkbits;
	u64 at = pos >> bits, end = ((u64)pos + length + i_blocksize(inode) - 1) >> bits;
	u64 lacks = 0;

	while (at < end) {
		struct ext4_map_blocks map = {
			.m_lblk = at,
			.m_len = min_t(u64, end - at, INT_MAX),
		};
		int has = 0;

		/* A file that is still in its inode has no blocks. */
		if (at < EXT_MAX_BLOCKS && !ext4_has_inline_data(inode))
			has = ext4_map_blocks(NULL, inode, &map, 0);
		/* What cannot be looked at is asked room for: the ext4 says what is wrong with it. */
		if (has < 0)
			return (lacks + end - at) << bits;
		if (!has)
			lacks += map.m_len;
		at += has ?: map.m_len;
	}
	return lacks << bits;
}

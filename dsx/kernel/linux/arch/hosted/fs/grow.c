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
#include <linux/buffer_head.h>
#include <linux/capability.h>
#include <linux/cred.h>
#include <linux/fs.h>
#include <linux/pagemap.h>
#include <linux/swap.h>
#include <linux/uidgid.h>

#include <../fs/ext4/ext4.h>
#include <../fs/ext4/ext4_extents.h>
#include <../fs/ext4/ext4_jbd2.h>

#include "grow.h"

/*
 * Lets go of what the disk's cache got of the groups from `first` on, which were just added. An ext4
 * with checksums reads both bitmaps of each new group to sum them, and each copy of its descriptors
 * is made there too: some 9 MiB for 144 GiB, and nobody uses them until something is written in
 * those groups. Without this they stay until the kernel has no memory left. What is in use, or
 * is written to meanwhile, stays. The journal was written out before, so the rest is on the disk.
 */
static void let_go(struct super_block *sb, ext4_group_t first)
{
	struct address_space *mapping = sb->s_bdev->bd_mapping;
	loff_t start = ext4_group_first_block_no(sb, first) << sb->s_blocksize_bits;
	unsigned long gone;

	/* The journal writes buffers and leaves their pages marked dirty, which would keep them. */
	if (filemap_write_and_wait_range(mapping, start, LLONG_MAX))
		return;
	invalidate_bh_lrus();
	lru_add_drain_all();
	gone = invalidate_mapping_pages(mapping, DIV_ROUND_UP(start, PAGE_SIZE), -1);
	pr_info("the ext4 grew by %u groups: %lu pages about them left the cache, %lu of its disk stay\n",
		EXT4_SB(sb)->s_groups_count - first, gone, mapping->nrpages);
}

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
	if (groups < sbi->s_groups_count)
		let_go(sb, groups);
	if (!error && groups < sbi->s_groups_count && ext4_has_group_desc_csum(sb) &&
	    test_opt(sb, INIT_INODE_TABLE))
		error = ext4_register_li_request(sb, groups);
	second = ext4_resize_end(sb, true);
	return error ?: second ?: 1;
}

bool hosted_ext4_lacking(struct inode *inode, loff_t *from, loff_t to, loff_t *past)
{
	unsigned int bits = inode->i_blkbits;
	u64 at = *from >> bits, end = ((u64)to + i_blocksize(inode) - 1) >> bits;

	while (at < end) {
		struct ext4_map_blocks map = {
			.m_lblk = at,
			.m_len = min_t(u64, end - at, INT_MAX),
		};
		int has = 0;

		/* A file that is still in its inode has no blocks. */
		if (at < EXT_MAX_BLOCKS && !ext4_has_inline_data(inode))
			has = ext4_map_blocks(NULL, inode, &map, 0);
		if (has <= 0) {
			*from = at << bits;
			/* What cannot be looked at is asked room for: the ext4 says what is wrong with it. */
			*past = (has < 0 ? end : at + map.m_len) << bits;
			return true;
		}
		at += has;
	}
	return false;
}

u64 hosted_ext4_lacks(struct inode *inode, loff_t pos, loff_t length)
{
	loff_t past;
	u64 lacks = 0;

	for (loff_t at = pos; hosted_ext4_lacking(inode, &at, pos + length, &past); at = past)
		lacks += past - at;
	return lacks;
}

u64 hosted_ext4_keeps(struct super_block *sb)
{
	struct ext4_sb_info *sbi = EXT4_SB(sb);

	return (ext4_r_blocks_count(sbi->s_es) +
		EXT4_C2B(sbi, atomic64_read(&sbi->s_resv_clusters))) << sb->s_blocksize_bits;
}

bool hosted_ext4_gives_all(struct super_block *sb)
{
	struct ext4_sb_info *sbi = EXT4_SB(sb);

	return uid_eq(sbi->s_resuid, current_fsuid()) ||
	       (!gid_eq(sbi->s_resgid, GLOBAL_ROOT_GID) && in_group_p(sbi->s_resgid)) ||
	       capable(CAP_SYS_RESOURCE);
}

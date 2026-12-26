// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Files of hosted_data by their handles (name_to_handle_at(), open_by_handle_at(), and overlayfs, which
 * keeps the handle of what a file was copied from). A file has ext4's number and generation here, so its
 * handle is the one ext4 gives it, and ext4 finds what it names.
 */

#include <linux/dcache.h>
#include <linux/err.h>
#include <linux/exportfs.h>
#include <linux/fs.h>

#include "data_inode.h"
#include "handles.h"

/* This file system's dentry for ext4's at `lower`, which it takes. */
static struct dentry *handle_over(struct super_block *sb, struct dentry *lower)
{
	struct dentry *dentry;
	struct inode *inode;

	if (IS_ERR_OR_NULL(lower))
		return lower;
	inode = data_inode_get(sb, lower);
	if (IS_ERR(inode)) {
		dput(lower);
		return ERR_CAST(inode);
	}
	dentry = d_obtain_alias(inode);
	/* One that has no name yet is new, and has nothing of ext4's. Another may have found it too. */
	if (IS_ERR(dentry) || cmpxchg(&dentry->d_fsdata, NULL, lower))
		dput(lower);
	return dentry;
}

static struct dentry *handle_to_dentry(struct super_block *sb, struct fid *fid, int length, int type)
{
	struct super_block *lower = FS(sb)->lower_sb;

	return handle_over(sb, lower->s_export_op->fh_to_dentry(lower, fid, length, type));
}

static struct dentry *handle_to_parent(struct super_block *sb, struct fid *fid, int length, int type)
{
	struct super_block *lower = FS(sb)->lower_sb;

	return handle_over(sb, lower->s_export_op->fh_to_parent(lower, fid, length, type));
}

static struct dentry *handle_parent(struct dentry *child)
{
	struct dentry *lower = data_lower(child);

	/* A folder that is in none of this file system's. */
	if (!lower || lower == lower->d_sb->s_root)
		return ERR_PTR(-ESTALE);
	return handle_over(child->d_sb, lower->d_sb->s_export_op->get_parent(lower));
}

const struct export_operations data_handles = {
	.encode_fh	= generic_encode_ino32_fh,
	.fh_to_dentry	= handle_to_dentry,
	.fh_to_parent	= handle_to_parent,
	.get_parent	= handle_parent,
};

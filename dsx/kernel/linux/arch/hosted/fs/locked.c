// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The files and folders of /data that are locked as their key goes.
 *
 * When a key of fscrypt is removed, the ext4 lets go of every inode that was unlocked with it and that nobody
 * uses: its names, its pages and its own key with it. Whoever looks for the file after that finds it locked.
 * The file system over it has an inode of its own for each, which holds the ext4's, and so does each of its
 * names. To the ext4 all of those are in use. So the ones over them go first. The key has a list of just the
 * inodes that were unlocked with it, so nothing else is looked at or let go of.
 */

#include <linux/dcache.h>
#include <linux/fs.h>
#include <linux/uaccess.h>

#include <../fs/crypto/fscrypt_private.h>

#include "locked.h"

bool locked_drops(const struct locked *locked, const struct inode *lower)
{
	const struct fscrypt_inode_info *info = fscrypt_get_inode_info(lower);
	const struct fscrypt_master_key *key = info ? info->ci_master_key : NULL;

	return key && (!READ_ONCE(key->mk_present) || key == READ_ONCE(locked->leaving));
}

/* Lets go of the names of `inode` that nobody uses, and of what is in it when it is a folder. */
static void locked_names(struct inode *inode)
{
	if (S_ISDIR(inode->i_mode)) {
		struct dentry *folder = d_find_any_alias(inode);

		if (folder) {
			shrink_dcache_parent(folder);
			dput(folder);
		}
	}
	d_prune_aliases(inode);
}

/* Lets go of what `sb` has over the inodes that were unlocked with `key`, and of the ext4's own. */
static void locked_let_go(struct locked *locked, struct super_block *sb, struct fscrypt_master_key *key)
{
	struct fscrypt_inode_info *info;
	struct inode *last = NULL;

	spin_lock(&key->mk_decrypted_inodes_lock);
	list_for_each_entry(info, &key->mk_decrypted_inodes, ci_master_key_link) {
		struct inode *lower = igrab(info->ci_inode), *over;

		if (!lower)
			continue;
		/* It stays on the list as long as it is held, so the next one is found from it. */
		spin_unlock(&key->mk_decrypted_inodes_lock);
		iput(last);
		last = lower;
		over = locked->over(sb, lower);
		if (over) {
			locked_names(over);
			iput(over);
		}
		locked_names(lower);
		cond_resched();
		spin_lock(&key->mk_decrypted_inodes_lock);
	}
	spin_unlock(&key->mk_decrypted_inodes_lock);
	iput(last);
}

/* Nothing is unlocked with the key any more: the program is told so. */
static long locked_all(struct fscrypt_remove_key_arg __user *arg, u32 status)
{
	return put_user(status & ~FSCRYPT_KEY_REMOVAL_STATUS_FLAG_FILES_BUSY, &arg->removal_status_flags);
}

long locked_remove(struct locked *locked, struct super_block *sb, struct file *lower, unsigned int cmd,
		   unsigned long arg)
{
	struct fscrypt_remove_key_arg __user *to = (void __user *)arg;
	struct super_block *lower_sb = file_inode(lower)->i_sb;
	struct fscrypt_key_specifier name;
	struct fscrypt_master_key *key;
	u32 status;
	long err;

	if (copy_from_user(&name, &to->key_spec, sizeof(name)))
		return -EFAULT;
	mutex_lock(&locked->one);
	key = fscrypt_find_master_key(lower_sb, &name);
	/* The ext4 finds only what is in use then. One that was removed before has gone from its list already. */
	if (key && READ_ONCE(key->mk_present)) {
		WRITE_ONCE(locked->leaving, key);
		locked_let_go(locked, sb, key);
		WRITE_ONCE(locked->leaving, NULL);
	}
	err = lower->f_op->unlocked_ioctl(lower, cmd, arg);
	/*
	 * A file may have been looked up again before the key was gone, or closed since an earlier removal. No
	 * more can be unlocked now.
	 */
	if (key && !err) {
		err = get_user(status, &to->removal_status_flags);
		if (!err && (status & FSCRYPT_KEY_REMOVAL_STATUS_FLAG_FILES_BUSY)) {
			locked_let_go(locked, sb, key);
			if (list_empty_careful(&key->mk_decrypted_inodes))
				err = locked_all(to, status);
		}
	}
	if (key)
		fscrypt_put_master_key(key);
	mutex_unlock(&locked->one);
	return err;
}

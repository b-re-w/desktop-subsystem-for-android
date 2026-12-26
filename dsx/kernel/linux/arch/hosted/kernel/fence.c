// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Fences a program of the guest signals itself (asm/hosted_fence.h), for the drivers of GPUs
 * whose work is done by a program of the host.
 */

#include <linux/dma-fence.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/miscdevice.h>
#include <linux/module.h>
#include <linux/mutex.h>
#include <linux/slab.h>
#include <linux/sync_file.h>
#include <linux/uaccess.h>

#include <asm/hosted_fence.h>

/* An open of the device. */
struct timeline {
	struct mutex lock;		/* the numbers and the list */
	struct list_head waiting;	/* what is not signalled yet, in order, each held */
	u64 context;
	u64 made;			/* the last number given */
};

/*
 * It keeps nothing of its timeline, which may be gone while somebody still holds a sync file.
 * The kernel frees it by `base`, so that is first.
 */
struct fence {
	struct dma_fence base;
	spinlock_t lock;
	struct list_head link;
};

static const char *fence_name(struct dma_fence *base)
{
	return "dsa_sync";
}

static const struct dma_fence_ops fence_ops = {
	.get_driver_name	= fence_name,
	.get_timeline_name	= fence_name,
};

/* Signals the fences up to number `last`. The caller holds the lock, or is the only one left. */
static void signal_up_to(struct timeline *it, u64 last, int error)
{
	struct fence *fence, *next;

	list_for_each_entry_safe(fence, next, &it->waiting, link) {
		if (fence->base.seqno > last)
			break;
		list_del(&fence->link);
		if (error)
			dma_fence_set_error(&fence->base, error);
		dma_fence_signal(&fence->base);
		dma_fence_put(&fence->base);
	}
}

static long fence_create(struct timeline *it, struct dsa_sync_create __user *user)
{
	struct dsa_sync_create create;
	struct sync_file *sync;
	struct fence *fence;
	long error;

	if (copy_from_user(&create, user, sizeof(create)))
		return -EFAULT;
	if (create.flags)
		return -EINVAL;
	fence = kzalloc(sizeof(*fence), GFP_KERNEL_ACCOUNT);
	if (!fence)
		return -ENOMEM;
	spin_lock_init(&fence->lock);

	/* The number counts once nothing can fail any more, so none is without a fence. */
	mutex_lock(&it->lock);
	create.point = it->made + 1;
	dma_fence_init(&fence->base, &fence_ops, &fence->lock, it->context, create.point);
	create.fd = get_unused_fd_flags(O_CLOEXEC);
	if (create.fd < 0) {
		error = create.fd;
		goto no_descriptor;
	}
	sync = sync_file_create(&fence->base);
	if (!sync) {
		error = -ENOMEM;
		goto no_file;
	}
	if (copy_to_user(user, &create, sizeof(create))) {
		error = -EFAULT;
		goto not_told;
	}
	it->made = create.point;
	list_add_tail(&fence->link, &it->waiting);
	mutex_unlock(&it->lock);
	fd_install(create.fd, sync->file);
	return 0;

not_told:
	fput(sync->file);
no_file:
	put_unused_fd(create.fd);
no_descriptor:
	mutex_unlock(&it->lock);
	dma_fence_put(&fence->base);
	return error;
}

static long fence_signal(struct timeline *it, const struct dsa_sync_signal __user *user)
{
	struct dsa_sync_signal signal;
	long error = 0;

	if (copy_from_user(&signal, user, sizeof(signal)))
		return -EFAULT;
	if (signal.flags || signal.error > 0 || signal.error < -MAX_ERRNO)
		return -EINVAL;
	mutex_lock(&it->lock);
	if (signal.point && signal.point <= it->made)
		signal_up_to(it, signal.point, signal.error);
	else
		error = -EINVAL;
	mutex_unlock(&it->lock);
	return error;
}

static long fence_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	switch (command) {
	case DSA_SYNC_CREATE:
		return fence_create(file->private_data, (void __user *)argument);
	case DSA_SYNC_SIGNAL:
		return fence_signal(file->private_data, (void __user *)argument);
	default:
		return -ENOTTY;
	}
}

static int fence_open(struct inode *inode, struct file *file)
{
	struct timeline *it = kzalloc(sizeof(*it), GFP_KERNEL_ACCOUNT);

	if (!it)
		return -ENOMEM;
	mutex_init(&it->lock);
	INIT_LIST_HEAD(&it->waiting);
	it->context = dma_fence_context_alloc(1);
	file->private_data = it;
	return 0;
}

static int fence_release(struct inode *inode, struct file *file)
{
	struct timeline *it = file->private_data;

	signal_up_to(it, U64_MAX, -ENOENT);
	kfree(it);
	return 0;
}

static const struct file_operations fence_fops = {
	.owner		= THIS_MODULE,
	.open		= fence_open,
	.release	= fence_release,
	.unlocked_ioctl	= fence_ioctl,
};

/* Every program that draws may open it: what it makes there is its own. */
static struct miscdevice fence_device = {
	.minor	= MISC_DYNAMIC_MINOR,
	.name	= "dsa_sync",
	.mode	= 0666,
	.fops	= &fence_fops,
};
builtin_misc_device(fence_device);

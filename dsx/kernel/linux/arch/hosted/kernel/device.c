// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's GPU, for guest processes: its render nodes, and the buffers and fences it shares as
 * descriptors (dmabuf, sync files, sync objects).
 *
 * Where the host's kernel carries out calls of guest processes (kernel/pass.c), each render node
 * of the host's is here at its own name, /dev/dri/renderD<minor>, and each open of it opens the
 * host's node in the host's process of this kernel. This kernel then checks and the host's kernel
 * does the work, as for a file of a host folder:
 *
 * - A device request or a read on the file passes: the descriptor is given to the host's process
 *   of the guest process with the request, and the call is made again there, where the host's
 *   kernel carries it out. Its argument's pointers are to the process's own memory, which is the
 *   host process's, so they mean the same there.
 * - The requests that make or take a descriptor (a buffer exported or imported, a fence's sync
 *   file) are carried out by the host's process of this kernel instead, on the same open file:
 *   a descriptor the host's kernel made in a guest's process would have a number this kernel
 *   never gave. What they make is a file of this kernel's, which holds the host's object, and is
 *   passed, mapped, waited on and closed as the node's file is.
 * - A map of the file or of a buffer is the host kernel's map, at the address this kernel chose.
 * - poll() asks the host whether the object is ready, and has it tell once when it becomes so
 *   (HOSTED_IRQ_DEVICE): nothing looks on a timer.
 *
 * A request that a driver of the host's makes a descriptor for in its own argument (an out-fence
 * of a submission) cannot be told apart from the others here, and its descriptor would have such
 * a number; the drivers' own libraries use sync objects instead.
 */

#include <linux/anon_inodes.h>
#include <linux/cdev.h>
#include <linux/device.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/major.h>
#include <linux/mm.h>
#include <linux/poll.h>
#include <linux/rcupdate.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/wait.h>
#include <linux/xarray.h>
#include <uapi/drm/drm.h>
#include <uapi/linux/dma-buf.h>
#include <uapi/linux/sync_file.h>

#include <asm/host.h>
#include <asm/host_table.h>
#include <asm/pass.h>
#include <asm/processor.h>

/* A file of the host's: an open render node, or an object it shares. */
struct hosted_object {
	/* The host's number for it. */
	unsigned long object;
	wait_queue_head_t wait;
	struct rcu_head rcu;
};

/* Every object by the host's number, for the host's news of them. */
static DEFINE_XARRAY(objects);

/* The most render nodes the host has that are shown; their minor numbers are below 256. */
#define NODES	64
/* DRM's major number, as drm_ioctl.h has it: this kernel has no DRM of its own. */
#define NODE_MAJOR	226
/* No descriptor in a request's argument. */
#define NONE	((unsigned long)-1)
/* The longest argument of a request that makes or takes a descriptor. */
#define ROOM	64

static struct hosted_object *object_new(unsigned long number)
{
	struct hosted_object *object = kzalloc(sizeof(*object), GFP_KERNEL);

	if (!object)
		return NULL;
	object->object = number;
	init_waitqueue_head(&object->wait);
	if (xa_is_err(xa_store(&objects, number, object, GFP_KERNEL))) {
		kfree(object);
		return NULL;
	}
	return object;
}

static void object_free(struct hosted_object *object)
{
	xa_erase(&objects, object->object);
	hosted_host->device_close(object->object);
	kfree_rcu(object, rcu);
}

void hosted_device_interrupt(void)
{
	unsigned long numbers[16], count, i;
	struct hosted_object *object;

	do {
		count = hosted_host->device_news(numbers, ARRAY_SIZE(numbers));
		rcu_read_lock();
		for (i = 0; i < count; i++) {
			object = xa_load(&objects, numbers[i]);
			if (object)
				wake_up_interruptible_poll(&object->wait, EPOLLIN | EPOLLOUT | EPOLLPRI);
		}
		rcu_read_unlock();
	} while (count == ARRAY_SIZE(numbers));
}

/* A request that makes or takes a descriptor: where it has it in its argument. */
struct descriptor_command {
	unsigned int command;
	unsigned long taken;
	unsigned long made;
};

static const struct descriptor_command descriptor_commands[] = {
	{ DRM_IOCTL_PRIME_HANDLE_TO_FD, NONE, offsetof(struct drm_prime_handle, fd) },
	{ DRM_IOCTL_PRIME_FD_TO_HANDLE, offsetof(struct drm_prime_handle, fd), NONE },
	{ DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, NONE, offsetof(struct drm_syncobj_handle, fd) },
	{ DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, offsetof(struct drm_syncobj_handle, fd), NONE },
	{ DMA_BUF_IOCTL_EXPORT_SYNC_FILE, NONE, offsetof(struct dma_buf_export_sync_file, fd) },
	{ DMA_BUF_IOCTL_IMPORT_SYNC_FILE, offsetof(struct dma_buf_import_sync_file, fd), NONE },
	{ SYNC_IOC_MERGE, offsetof(struct sync_merge_data, fd2), offsetof(struct sync_merge_data, fence) },
};

static const struct descriptor_command *descriptor_command(unsigned int command)
{
	unsigned int i;

	for (i = 0; i < ARRAY_SIZE(descriptor_commands); i++)
		if (descriptor_commands[i].command == command)
			return &descriptor_commands[i];
	return NULL;
}

/* A request whose descriptor is one of this kernel's own, which the host does not have. */
static bool refused(unsigned int command)
{
	return command == DRM_IOCTL_SYNCOBJ_EVENTFD;
}

static const struct file_operations object_fops;

/* The open flags of the file a request made, as the request asks. */
static int flags_of(unsigned int command, const u8 *argument)
{
	const struct drm_prime_handle *prime = (const void *)argument;

	if (command == DRM_IOCTL_PRIME_HANDLE_TO_FD)
		return (prime->flags & DRM_CLOEXEC ? O_CLOEXEC : 0) |
		       (prime->flags & DRM_RDWR ? O_RDWR : O_RDONLY);
	return O_CLOEXEC | O_RDWR;
}

/* Carries out a request that makes or takes a descriptor, in the host's process of this kernel. */
static long descriptor_request(struct hosted_object *object, const struct descriptor_command *it,
			       unsigned int command, unsigned long user)
{
	unsigned long size = _IOC_SIZE(command);
	struct hosted_object *made = NULL;
	struct file *taken = NULL, *file = NULL;
	u8 argument[ROOM];
	int fd = -1, flags;
	s32 number;
	long result;

	if (size > sizeof(argument))
		return -EINVAL;
	if (copy_from_user(argument, (void __user *)user, size))
		return -EFAULT;
	if (it->taken != NONE) {
		memcpy(&number, argument + it->taken, sizeof(number));
		taken = fget(number);
		if (!taken || taken->f_op != &object_fops) {
			if (taken)
				fput(taken);
			return -EBADF;
		}
		number = ((struct hosted_object *)taken->private_data)->object;
		memcpy(argument + it->taken, &number, sizeof(number));
	}
	result = hosted_host->device_command(object->object, command, argument, size, it->taken,
					     it->made);
	if (taken)
		fput(taken);
	if (result < 0 || it->made == NONE)
		goto out;

	/* The object made is a file of this kernel's, at a descriptor of its own. */
	memcpy(&number, argument + it->made, sizeof(number));
	flags = flags_of(command, argument);
	made = object_new(number);
	if (!made) {
		hosted_host->device_close(number);
		return -ENOMEM;
	}
	fd = get_unused_fd_flags(flags & O_CLOEXEC);
	if (fd < 0) {
		object_free(made);
		return fd;
	}
	file = anon_inode_getfile("[hosted_gpu]", &object_fops, made, flags & O_ACCMODE);
	if (IS_ERR(file)) {
		put_unused_fd(fd);
		object_free(made);
		return PTR_ERR(file);
	}
	number = fd;
	memcpy(argument + it->made, &number, sizeof(number));
out:
	if (copy_to_user((void __user *)user, argument, size)) {
		if (file) {
			put_unused_fd(fd);
			fput(file);
		}
		return -EFAULT;
	}
	if (file)
		fd_install(fd, file);
	return result;
}

/* A request on a file of the host's: carried out here, or passed to the host's kernel. */
static long request(struct file *file, unsigned int command, unsigned long user,
		    unsigned long rights)
{
	struct hosted_object *object = file->private_data;
	const struct descriptor_command *it = descriptor_command(command);

	if (it)
		return descriptor_request(object, it, command, user);
	if (refused(command))
		return -EOPNOTSUPP;
	/* The call is made again, by the host's kernel. */
	if (!hosted_pass_device(file, object->object, rights, command))
		return -EOPNOTSUPP;
	return -ERESTARTNOINTR;
}

static long node_ioctl(struct file *file, unsigned int command, unsigned long user)
{
	if (_IOC_TYPE(command) != DRM_IOCTL_BASE)
		return -ENOTTY;
	return request(file, command, user, HOSTED_PASS_READ | HOSTED_PASS_IOCTL);
}

static long object_ioctl(struct file *file, unsigned int command, unsigned long user)
{
	if (_IOC_TYPE(command) != DMA_BUF_BASE && _IOC_TYPE(command) != SYNC_IOC_MAGIC)
		return -ENOTTY;
	return request(file, command, user, HOSTED_PASS_IOCTL);
}

/* A read of the node's events passes, with its requests. */
static ssize_t node_read(struct file *file, char __user *to, size_t length, loff_t *at)
{
	struct hosted_object *object = file->private_data;

	if (!hosted_pass_device(file, object->object, HOSTED_PASS_READ | HOSTED_PASS_IOCTL, 0))
		return -EOPNOTSUPP;
	return -ERESTARTNOINTR;
}

static __poll_t object_poll(struct file *file, poll_table *wait)
{
	struct hosted_object *object = file->private_data;
	__poll_t events = poll_requested_events(wait) & (EPOLLIN | EPOLLOUT | EPOLLPRI);

	poll_wait(file, &object->wait, wait);
	if (!events)
		events = EPOLLIN | EPOLLOUT | EPOLLPRI;
	/* The host tells once when it is ready, where somebody waits. */
	return (__force __poll_t)hosted_host->device_ready(object->object, (__force unsigned long)events,
							   wait && wait->_qproc);
}

static int object_mmap(struct file *file, struct vm_area_struct *vma)
{
	struct hosted_object *object = file->private_data;
	unsigned long access = 0;
	long done;

	if (vma->vm_flags & VM_READ)
		access |= HOSTED_ACCESS_READ;
	if (vma->vm_flags & VM_WRITE)
		access |= HOSTED_ACCESS_WRITE;
	if (vma->vm_flags & VM_EXEC)
		access |= HOSTED_ACCESS_EXECUTE;
	/*
	 * The host's kernel maps the device's memory there: this kernel has no page of it, and a
	 * child made by fork does not have it, as it has no such map on the host.
	 */
	vm_flags_set(vma, VM_IO | VM_PFNMAP | VM_DONTEXPAND | VM_DONTDUMP | VM_DONTCOPY);
	done = hosted_host->device_map(current->thread.guest, vma->vm_start,
				       vma->vm_end - vma->vm_start, object->object,
				       vma->vm_pgoff << PAGE_SHIFT, access);
	return done < 0 ? done : 0;
}

static loff_t object_seek(struct file *file, loff_t offset, int whence)
{
	struct hosted_object *object = file->private_data;
	long at = hosted_host->device_seek(object->object, offset, whence);

	if (at >= 0)
		file->f_pos = at;
	return at;
}

static int object_release(struct inode *inode, struct file *file)
{
	object_free(file->private_data);
	return 0;
}

static const struct file_operations object_fops = {
	.owner		= THIS_MODULE,
	.unlocked_ioctl	= object_ioctl,
	.poll		= object_poll,
	.mmap		= object_mmap,
	.llseek		= object_seek,
	.release	= object_release,
};

static int node_open(struct inode *inode, struct file *file)
{
	long number = hosted_host->device_open(iminor(inode));
	struct hosted_object *object;

	if (number < 0)
		return number;
	object = object_new(number);
	if (!object) {
		hosted_host->device_close(number);
		return -ENOMEM;
	}
	file->private_data = object;
	return 0;
}

static const struct file_operations node_fops = {
	.owner		= THIS_MODULE,
	.open		= node_open,
	.read		= node_read,
	.unlocked_ioctl	= node_ioctl,
	.poll		= object_poll,
	.mmap		= object_mmap,
	.llseek		= noop_llseek,
	.release	= object_release,
};

/* Each node at dri/<name>, which any program may open, as the host's own. */
static char *node_name(const struct device *dev, umode_t *mode)
{
	if (mode)
		*mode = 0666;
	return kasprintf(GFP_KERNEL, "dri/%s", dev_name(dev));
}

static const struct class node_class = {
	.name		= "drm",
	.devnode	= node_name,
};

static struct cdev node_cdev;

static int __init device_init(void)
{
	unsigned long minors[NODES], count, i;
	int error;

	count = min_t(unsigned long, hosted_host->device_find(minors, NODES), NODES);
	if (!count)
		return 0;
	error = register_chrdev_region(MKDEV(NODE_MAJOR, 0), 256, "drm");
	if (error)
		return error;
	cdev_init(&node_cdev, &node_fops);
	error = cdev_add(&node_cdev, MKDEV(NODE_MAJOR, 0), 256);
	if (!error)
		error = class_register(&node_class);
	if (error) {
		unregister_chrdev_region(MKDEV(NODE_MAJOR, 0), 256);
		return error;
	}
	for (i = 0; i < count; i++)
		if (minors[i] < 256)
			device_create(&node_class, NULL, MKDEV(NODE_MAJOR, minors[i]), NULL,
				      "renderD%lu", minors[i]);
	return 0;
}
device_initcall(device_init);

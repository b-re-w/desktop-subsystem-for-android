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
 * - A call that cannot pass is made once by the host's process of the guest process, on this
 *   kernel's word, while the thread waits holding no processor (hosted_device_carry): a call of
 *   a thread that a debugger or the audit follows, whose every call this kernel sees, one its own
 *   seccomp filters may refuse, and one whose descriptor the process's table has no room for.
 *   This kernel sees the call begin and end as for any other of its calls.
 * - The requests that make or take a descriptor (a buffer exported or imported, a fence's sync
 *   file) are carried out by the host's process of this kernel instead, on the same open file:
 *   a descriptor the host's kernel made in a guest's process would have a number this kernel
 *   never gave. What they make is a file of this kernel's, which holds the host's object, and is
 *   passed, mapped, waited on and closed as the node's file is.
 * - A driver's own submission that takes or makes a fence's descriptor (the host says which, by
 *   the node's driver) is made by the guest's process with the host's descriptor of the fence it
 *   takes in place of the guest's, and the fence it makes comes to this kernel as such a file.
 * - A sync object that signals an eventfd of the guest's (DRM_IOCTL_SYNCOBJ_EVENTFD) signals an
 *   eventfd of the host's instead, and the host tells when it did (HOSTED_IRQ_DEVICE).
 * - A map of the file or of a buffer is the host kernel's map, at the address this kernel chose,
 *   which a child made by fork has too.
 *   Where this kernel itself reads or writes there for the process (a pipe's bytes, a debugger's
 *   word), the host maps the bytes in the kernel's process for that one copy.
 * - poll() asks the host whether the object is ready, and has it tell once when it becomes so
 *   (HOSTED_IRQ_DEVICE): nothing looks on a timer.
 *
 * Each node's device is shown as the host describes it, under /sys/dev/char/226:<minor>/device:
 * its bus, its ids and its uevent, which libdrm reads (drmGetDevice2).
 *
 * This kernel may have cards of its own beside them (CONFIG_DRM), whose core takes every number of
 * the major and the class "drm" for itself. A node of the host's then takes its one number, which is
 * kept from the core's cards, and is a device of the core's class.
 */

#include <linux/anon_inodes.h>
#include <linux/cdev.h>
#include <linux/device.h>
#include <linux/eventfd.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/major.h>
#include <linux/mm.h>
#include <linux/mutex.h>
#include <linux/platform_device.h>
#include <linux/poll.h>
#include <linux/printk.h>
#include <linux/rcupdate.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include <linux/wait.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>
#include <uapi/drm/drm.h>
#include <uapi/linux/dma-buf.h>
#include <uapi/linux/sync_file.h>

#include <asm/host.h>
#include <asm/host_device.h>
#include <asm/host_table.h>
#include <asm/pass.h>
#include <asm/mmu_context.h>
#include <asm/processor.h>
#include <asm/unistd.h>

#ifdef CONFIG_DRM
#include <drm/drm_file.h>

/* The DRM core's class, NULL when the core did not start (drivers/gpu/drm/drm_internal.h). */
extern struct class *drm_class;
#endif

/* The most requests of a node's driver that take or make fences' descriptors. */
#define FENCED	8

/* A file of the host's: an open render node, or an object it shares. */
struct hosted_object {
	/* The host's number for it. */
	unsigned long object;
	wait_queue_head_t wait;
	struct rcu_head rcu;
	/* A node's: its driver's requests that take or make fences' descriptors. */
	unsigned long fenced[FENCED];
	unsigned long fenced_count;
	/* An eventfd of the host's: the guest's it stands for, and the node that signals it. */
	struct eventfd_ctx *signal;
	struct hosted_object *node;
	struct list_head place;
};

/* Every object by the host's number, for the host's news of them. */
static DEFINE_XARRAY(objects);

/*
 * The eventfds of the host's that sync objects are still to signal, each until it was signalled
 * or its node closed. The host's news of one has them looked at, in a task, as they are few.
 */
static LIST_HEAD(signals);
static DEFINE_MUTEX(signals_lock);
static void signals_look(struct work_struct *work);
static DECLARE_WORK(signals_work, signals_look);

/* The most render nodes the host has that are shown. */
#define NODES	64
/* DRM's major number, as drm_ioctl.h has it for a kernel with a DRM core. */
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
	INIT_LIST_HEAD(&object->place);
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
	if (object->signal)
		eventfd_ctx_put(object->signal);
	kfree_rcu(object, rcu);
}

/*
 * Each eventfd of the host's that was signalled has the guest's signalled, and goes, as DRM's
 * entry for it does. The others stay watched.
 */
static void signals_look(struct work_struct *work)
{
	struct hosted_object *signal, *next;

	mutex_lock(&signals_lock);
	list_for_each_entry_safe(signal, next, &signals, place) {
		if (!hosted_host->device_ready(signal->object, EPOLLIN, 0))
			continue;
		list_del(&signal->place);
		eventfd_signal(signal->signal);
		object_free(signal);
	}
	mutex_unlock(&signals_lock);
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
			if (!object)
				continue;
			if (object->signal)
				schedule_work(&signals_work);
			else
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

static const struct file_operations object_fops;
static const struct file_operations node_fops;

/* The open flags of the file a request made, as the request asks. */
static int flags_of(unsigned int command, const u8 *argument)
{
	const struct drm_prime_handle *prime = (const void *)argument;

	if (command == DRM_IOCTL_PRIME_HANDLE_TO_FD)
		return (prime->flags & DRM_CLOEXEC ? O_CLOEXEC : 0) |
		       (prime->flags & DRM_RDWR ? O_RDWR : O_RDONLY);
	return O_CLOEXEC | O_RDWR;
}

/* The object behind the guest's descriptor `fd`, held, when it is one of the host's. */
struct file *hosted_shared_file(int fd)
{
	struct file *file = fget(fd);

	if (file && file->f_op != &object_fops) {
		fput(file);
		return NULL;
	}
	return file;
}

struct file *hosted_device_file(int fd, unsigned long *object)
{
	struct file *file = hosted_shared_file(fd);

	if (file)
		*object = ((struct hosted_object *)file->private_data)->object;
	return file;
}

/*
 * The object `number` the host made, as a new file of this kernel's with `flags`, at a descriptor
 * it reserved, written to the caller's `to`. Its descriptor, or a negative error number; the
 * object is gone then.
 */
int hosted_shared_descriptor(unsigned long number, int flags, int __user *to)
{
	struct hosted_object *made = object_new(number);
	struct file *file;
	int fd;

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
	if (put_user(fd, to)) {
		put_unused_fd(fd);
		fput(file);
		return -EFAULT;
	}
	fd_install(fd, file);
	return fd;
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
		taken = hosted_shared_file(number);
		if (!taken)
			return -EBADF;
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

long hosted_device_carry(unsigned long object, unsigned long number, unsigned long first,
			 unsigned long second)
{
	unsigned long thread = current->thread.guest;
	unsigned long arguments[6] = {};
	long own, result;

	own = hosted_host->device_give(thread, object);
	if (own < 0)
		return own;
	arguments[0] = own;
	arguments[1] = first;
	arguments[2] = second;
	result = hosted_host->device_start(thread, number, arguments);
	if (result >= 0) {
		/* Let go: the task waits for the thread to ask, holding no processor. */
		if (result)
			hosted_guest_away();
		result = hosted_host->device_called(thread);
	}
	hosted_host->device_drop(thread, own);
	return result;
}

/* Where device_fences says a request holds fences' descriptors. */
enum { SPOT_TAKEN, SPOT_MADE, SPOT_POINTER, SPOT_FIELD, SPOTS };
enum { FENCES_NONE, FENCES_THERE, FENCES_HERE };

/*
 * A driver's submission that takes or makes a fence's descriptor, made once by the host's
 * process of the thread: the fence it takes is there at a descriptor of the process's own for
 * the call, and the one it makes comes here as a file of this kernel's.
 */
static long fenced_request(struct hosted_object *node, unsigned int command, unsigned long user,
			   const unsigned long *spots)
{
	unsigned long thread = current->thread.guest;
	s32 __user *taken_at = NULL, *made_at = NULL;
	struct file *taken = NULL;
	long own = -1, result;
	s32 guest = 0, made;
	u64 pointer;

	if (spots[SPOT_TAKEN] != NONE) {
		taken_at = (s32 __user *)(user + spots[SPOT_TAKEN]);
		if (get_user(guest, taken_at))
			return -EFAULT;
		/* The host's drivers say the same of a descriptor that is no fence. */
		taken = hosted_shared_file(guest);
		if (!taken)
			return -EINVAL;
		own = hosted_host->device_give(thread,
					       ((struct hosted_object *)taken->private_data)->object);
		if (own < 0) {
			fput(taken);
			return own;
		}
		if (put_user((s32)own, taken_at)) {
			result = -EFAULT;
			goto out;
		}
	}
	result = hosted_device_carry(node->object, __NR_ioctl, command, user);
	if (result < 0)
		goto out;
	if (spots[SPOT_MADE] != NONE) {
		made_at = (s32 __user *)(user + spots[SPOT_MADE]);
	} else if (spots[SPOT_POINTER] != NONE) {
		if (get_user(pointer, (u64 __user *)(user + spots[SPOT_POINTER])))
			goto out;
		if (pointer)
			made_at = (s32 __user *)(unsigned long)(pointer + spots[SPOT_FIELD]);
	}
	if (made_at && !get_user(made, made_at) && made >= 0) {
		long number = hosted_host->device_fetch(thread, made);

		if (number < 0) {
			put_user(-1, made_at);
		} else if (hosted_shared_descriptor(number, O_CLOEXEC | O_RDONLY, made_at) < 0) {
			put_user(-1, made_at);
		}
		/* The descriptor the guest gave is where the one made is now. */
		if (made_at == taken_at)
			taken_at = NULL;
	}
out:
	if (taken) {
		/* The argument says the guest's descriptor again, as the guest wrote it. */
		if (taken_at)
			put_user(guest, taken_at);
		hosted_host->device_drop(thread, own);
		fput(taken);
	}
	return result;
}

/*
 * DRM_IOCTL_SYNCOBJ_EVENTFD: the guest's eventfd is one of this kernel's, which the host's
 * kernel does not have. The sync object signals an eventfd of the host's instead, which the
 * host watches, and this kernel signals the guest's when the host says it was.
 */
static long eventfd_request(struct hosted_object *node, unsigned int command, unsigned long user)
{
	struct drm_syncobj_eventfd argument;
	struct hosted_object *signal;
	struct eventfd_ctx *guest;
	long number, result;

	if (copy_from_user(&argument, (void __user *)user, sizeof(argument)))
		return -EFAULT;
	guest = eventfd_ctx_fdget(argument.fd);
	if (IS_ERR(guest))
		return PTR_ERR(guest);
	number = hosted_host->device_eventfd();
	if (number < 0) {
		eventfd_ctx_put(guest);
		return number;
	}
	signal = object_new(number);
	if (!signal) {
		hosted_host->device_close(number);
		eventfd_ctx_put(guest);
		return -ENOMEM;
	}
	signal->signal = guest;
	signal->node = node;
	argument.fd = number;
	result = hosted_host->device_command(node->object, command, &argument, sizeof(argument),
					     offsetof(struct drm_syncobj_eventfd, fd), NONE);
	if (result < 0) {
		object_free(signal);
		return result;
	}
	mutex_lock(&signals_lock);
	list_add_tail(&signal->place, &signals);
	mutex_unlock(&signals_lock);
	/* Signalled already, or the host tells once when it is. */
	if (hosted_host->device_ready(number, EPOLLIN, 1))
		schedule_work(&signals_work);
	return result;
}

/* Whether `command` is one of the node's driver's requests that may hold fences. */
static bool fenced(struct hosted_object *node, unsigned int command)
{
	unsigned long i;

	for (i = 0; i < node->fenced_count; i++)
		if (node->fenced[i] == command)
			return true;
	return false;
}

/* A driver's request that may hold fences: where it does, as the host says. */
static long fences_request(struct file *file, unsigned int command, unsigned long user)
{
	struct hosted_object *node = file->private_data;
	unsigned long size = _IOC_SIZE(command), spots[SPOTS], kind;
	struct descriptor_command here;
	u8 argument[ROOM * 2];

	if (size > sizeof(argument))
		return -EINVAL;
	if (copy_from_user(argument, (void __user *)user, size))
		return -EFAULT;
	kind = hosted_host->device_fences(node->object, command, argument, size, spots);
	if (kind == FENCES_NONE)
		return hosted_device_carry(node->object, __NR_ioctl, command, user);
	if (kind == FENCES_HERE) {
		here.command = command;
		here.taken = spots[SPOT_TAKEN];
		here.made = spots[SPOT_MADE];
		return descriptor_request(node, &here, command, user);
	}
	return fenced_request(node, command, user, spots);
}

/* A request on a file of the host's: carried out here, or passed to the host's kernel. */
static long request(struct file *file, unsigned int command, unsigned long user,
		    unsigned long rights)
{
	struct hosted_object *object = file->private_data;
	const struct descriptor_command *it = descriptor_command(command);

	if (it)
		return descriptor_request(object, it, command, user);
	if (file->f_op == &node_fops) {
		if (command == DRM_IOCTL_SYNCOBJ_EVENTFD)
			return eventfd_request(object, command, user);
		/* Never passed as it stands, whatever its flags say this time. */
		if (fenced(object, command))
			return fences_request(file, command, user);
	}
	/* The call is made again, by the host's kernel, or once by the thread's host process. */
	if (!hosted_pass_device(file, object->object, rights, command, __NR_ioctl))
		return hosted_device_carry(object->object, __NR_ioctl, command, user);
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

/*
 * A read of the node's events passes, with its requests. The host's kernel gives one event or more
 * at the start of `to`, whose page may not be in the process yet: then the call is here again.
 */
static ssize_t node_read(struct file *file, char __user *to, size_t length, loff_t *at)
{
	struct hosted_object *object = file->private_data;

	if (length && !hosted_pass_bring((unsigned long)to, min(length, PAGE_SIZE),
					 HOSTED_ACCESS_WRITE))
		return -EFAULT;
	if (!hosted_pass_device(file, object->object, HOSTED_PASS_READ | HOSTED_PASS_IOCTL, 0,
				__NR_read))
		return hosted_device_carry(object->object, __NR_read, (unsigned long)to, length);
	return -ERESTARTNOINTR;
}

__poll_t hosted_device_poll(struct file *file, poll_table *wait)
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

/*
 * The host's kernel maps the device's memory in the process: this kernel's tables have no page of
 * it, so nothing that follows the tables (mm/space.c) says that it came, changed or went. What
 * happens to such an area is told to the host here instead: each time it is mapped, moved or
 * given another access, when a child made by fork first runs, and when it goes. Until then the
 * host keeps it, whatever the tables say of the addresses around it.
 */
static int object_map(struct vm_area_struct *vma, unsigned long start, unsigned long end,
		      unsigned long flags)
{
	struct hosted_object *object = vma->vm_file->private_data;
	unsigned long access = 0;
	long done;

	if (flags & VM_READ)
		access |= HOSTED_ACCESS_READ;
	if (flags & VM_WRITE)
		access |= HOSTED_ACCESS_WRITE;
	if (flags & VM_EXEC)
		access |= HOSTED_ACCESS_EXECUTE;
	done = hosted_host->device_map(current->thread.guest, start, end - start, object->object,
				       (vma->vm_pgoff << PAGE_SHIFT) + (start - vma->vm_start),
				       access);
	return done < 0 ? done : 0;
}

/* A copy of an area: for a child's process, which the host has not made yet, or a part of one. */
static void object_vma_open(struct vm_area_struct *vma)
{
	if (vma->vm_mm != current->mm)
		vma->vm_mm->context.devices_due = true;
}

/* The area goes, or the part of one that was split off for it. */
static void object_vma_close(struct vm_area_struct *vma)
{
	struct mm_struct *mm = vma->vm_mm;

	/* With its last user the host's process goes, or went on with another program. */
	if (!mm->context.space || !atomic_read(&mm->mm_users))
		return;
	hosted_host->device_unmap(mm->context.space, vma->vm_start, vma->vm_end - vma->vm_start);
	hosted_host->space_settle(mm->context.space);
}

static int object_vma_mprotect(struct vm_area_struct *vma, unsigned long start,
			       unsigned long end, unsigned long flags)
{
	return object_map(vma, start, end, flags);
}

/* The area is a new one at another address; the old one closes. */
static int object_vma_mremap(struct vm_area_struct *vma)
{
	return object_map(vma, vma->vm_start, vma->vm_end, vma->vm_flags);
}

static const struct vm_operations_struct object_vm_ops = {
	.open		= object_vma_open,
	.close		= object_vma_close,
	.mprotect	= object_vma_mprotect,
	.mremap		= object_vma_mremap,
};

bool hosted_device_bytes(struct vm_area_struct *vma, unsigned long address, void *kernel,
			 unsigned long count, bool write)
{
	unsigned long offset = offset_in_page(address), length = PAGE_ALIGN(offset + count);
	struct hosted_object *object;
	unsigned long window;
	int error;

	if (vma->vm_ops != &object_vm_ops)
		return false;
	object = vma->vm_file->private_data;
	window = hosted_host->device_window(object->object,
					    (vma->vm_pgoff << PAGE_SHIFT) +
					    (address - offset - vma->vm_start), length, write);
	/* NVIDIA's driver maps some memory only in the process that asked for it. */
	if (!window)
		return hosted_host->device_reach(vma->vm_mm->context.space, address, kernel, count,
						 write);
	/* The device may have taken its memory away: the touch then fails, as the process's would. */
	if (write)
		error = hosted_try_copy((void *)(window + offset), kernel, count);
	else
		error = hosted_try_copy(kernel, (void *)(window + offset), count);
	hosted_host->device_window_close(window, length);
	return !error;
}

void hosted_devices_inherit(void)
{
	struct mm_struct *mm = current->mm;
	struct vm_area_struct *vma;
	VMA_ITERATOR(areas, mm, 0);

	if (!mm->context.devices_due)
		return;
	/* The child's only thread, before any of its code. */
	mm->context.devices_due = false;
	mmap_read_lock(mm);
	for_each_vma(areas, vma) {
		if (vma->vm_ops == &object_vm_ops &&
		    object_map(vma, vma->vm_start, vma->vm_end, vma->vm_flags))
			pr_warn_ratelimited("hosted: a child does not have its maker's device memory at %lx\n",
					    vma->vm_start);
	}
	mmap_read_unlock(mm);
}

int hosted_device_mmap(struct file *file, struct vm_area_struct *vma)
{
	int error;

	vm_flags_set(vma, VM_IO | VM_PFNMAP | VM_DONTEXPAND | VM_DONTDUMP);
	error = object_map(vma, vma->vm_start, vma->vm_end, vma->vm_flags);
	if (!error)
		vma->vm_ops = &object_vm_ops;
	return error;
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
	.poll		= hosted_device_poll,
	.mmap		= hosted_device_mmap,
	.llseek		= object_seek,
	.release	= object_release,
};

unsigned long hosted_device_object(struct file *file)
{
	return ((struct hosted_object *)file->private_data)->object;
}

int hosted_device_open(struct file *file, unsigned long node)
{
	long number = hosted_host->device_open(node);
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

static int node_open(struct inode *inode, struct file *file)
{
	int error = hosted_device_open(file, iminor(inode));
	struct hosted_object *object = file->private_data;

	if (!error)
		object->fenced_count = hosted_host->device_fenced(object->object, object->fenced,
								  FENCED);
	return error;
}

/* The node closes: the eventfds its sync objects would have signalled go with them. */
int hosted_device_release(struct inode *inode, struct file *file)
{
	struct hosted_object *node = file->private_data, *signal, *next;

	mutex_lock(&signals_lock);
	list_for_each_entry_safe(signal, next, &signals, place) {
		if (signal->node != node)
			continue;
		list_del(&signal->place);
		object_free(signal);
	}
	mutex_unlock(&signals_lock);
	object_free(node);
	return 0;
}

static const struct file_operations node_fops = {
	.owner		= THIS_MODULE,
	.open		= node_open,
	.read		= node_read,
	.unlocked_ioctl	= node_ioctl,
	.poll		= hosted_device_poll,
	.mmap		= hosted_device_mmap,
	.llseek		= noop_llseek,
	.release	= hosted_device_release,
};

/* Each node at dri/<name>, which any program may open, as the host's own. */
static char *node_name(const struct device *dev, umode_t *mode, kuid_t *uid, kgid_t *gid)
{
	if (mode)
		*mode = 0666;
	return kasprintf(GFP_KERNEL, "dri/%s", dev_name(dev));
}

static void node_free(struct device *dev)
{
	kfree(dev);
}

/* Of the name the DRM core's own nodes have, which a uevent says. */
static const struct device_type node_type = {
	.name		= "drm_minor",
	.devnode	= node_name,
	.release	= node_free,
};

/* The nodes' class where no DRM core has made it. */
static const struct class node_class = {
	.name		= "drm",
};

/*
 * The host's devices behind the nodes, as the host describes them (device_facts): each on a bus
 * of its subsystem's name, with the files libdrm reads for its ids and the host's uevent.
 */

/* The files of a device, in the order of fact_attributes. */
static const char *const fact_names[] = {
	"vendor", "device", "subsystem_vendor", "subsystem_device", "revision", "class",
};
#define FACTS		ARRAY_SIZE(fact_names)
/* The most uevent lines of a device, and devices of one node. */
#define EVENTS		24
#define LEVELS		2

struct described {
	/* The device: `own` on a bus of this file's, or a platform device's. */
	struct device *dev;
	struct device own;
	char *subsystem;
	char *name;
	char *values[FACTS];
	char *events[EVENTS];
	unsigned int event_count;
};

static struct described *described[NODES * LEVELS];
static unsigned int described_count;

static struct described *described_of(const struct device *dev)
{
	unsigned int i;

	for (i = 0; i < described_count; i++)
		if (described[i]->dev == dev)
			return described[i];
	return NULL;
}

static ssize_t fact_show(struct device *dev, struct device_attribute *attr, char *text);

static struct device_attribute fact_attributes[] = {
	__ATTR(vendor, 0444, fact_show, NULL),
	__ATTR(device, 0444, fact_show, NULL),
	__ATTR(subsystem_vendor, 0444, fact_show, NULL),
	__ATTR(subsystem_device, 0444, fact_show, NULL),
	__ATTR(revision, 0444, fact_show, NULL),
	__ATTR(class, 0444, fact_show, NULL),
};

static ssize_t fact_show(struct device *dev, struct device_attribute *attr, char *text)
{
	struct described *it = described_of(dev);
	unsigned int at = attr - fact_attributes;

	if (!it || at >= FACTS || !it->values[at])
		return -ENOENT;
	return sysfs_emit(text, "%s\n", it->values[at]);
}

static struct attribute *fact_list[] = {
	&fact_attributes[0].attr, &fact_attributes[1].attr, &fact_attributes[2].attr,
	&fact_attributes[3].attr, &fact_attributes[4].attr, &fact_attributes[5].attr, NULL,
};

/* Only the files the host has for the device. */
static umode_t fact_visible(struct kobject *kobj, struct attribute *attr, int at)
{
	struct described *it = described_of(kobj_to_dev(kobj));

	return it && at < FACTS && it->values[at] ? attr->mode : 0;
}

static const struct attribute_group fact_group = {
	.attrs		= fact_list,
	.is_visible	= fact_visible,
};

static const struct attribute_group *fact_groups[] = { &fact_group, NULL };

static int fact_uevent(const struct device *dev, struct kobj_uevent_env *env)
{
	struct described *it = described_of(dev);
	unsigned int i;
	int error;

	for (i = 0; it && i < it->event_count; i++) {
		error = add_uevent_var(env, "%s", it->events[i]);
		if (error)
			return error;
	}
	return 0;
}

/* The devices are the host's for as long as this kernel runs. */
static void fact_release(struct device *dev)
{
}

static const struct device_type fact_type = {
	.groups		= fact_groups,
	.uevent		= fact_uevent,
	.release	= fact_release,
};

/* The buses this file made, by the subsystems' names. */
struct fact_bus {
	struct bus_type bus;
	struct list_head all;
};
static LIST_HEAD(fact_buses);

static const struct bus_type *bus_named(const char *name)
{
	struct fact_bus *it;

	list_for_each_entry(it, &fact_buses, all)
		if (!strcmp(it->bus.name, name))
			return &it->bus;
	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return NULL;
	it->bus.name = kstrdup(name, GFP_KERNEL);
	if (!it->bus.name || bus_register(&it->bus)) {
		kfree(it->bus.name);
		kfree(it);
		return NULL;
	}
	list_add(&it->all, &fact_buses);
	return &it->bus;
}

static void described_free(struct described *it)
{
	unsigned int i;

	kfree(it->subsystem);
	kfree(it->name);
	for (i = 0; i < FACTS; i++)
		kfree(it->values[i]);
	for (i = 0; i < it->event_count; i++)
		kfree(it->events[i]);
	kfree(it);
}

/* Reads one device's lines from `*text` on, up to the next device's line. */
static struct described *described_read(char **text)
{
	struct described *it = kzalloc(sizeof(*it), GFP_KERNEL);
	char *line, *value;
	unsigned int i;

	if (!it)
		return NULL;
	while ((line = strsep(text, "\n"))) {
		if (!*line)
			continue;
		value = strchr(line, ' ');
		if (!value)
			continue;
		*value++ = 0;
		if (!strcmp(line, "device")) {
			if (it->name) {
				/* The next device's line: read again from it. */
				value[-1] = ' ';
				if (*text)
					(*text)[-1] = '\n';
				*text = line;
				break;
			}
			line = strsep(&value, " ");
			if (!value)
				break;
			it->subsystem = kstrdup(line, GFP_KERNEL);
			it->name = kstrdup(value, GFP_KERNEL);
		} else if (!strcmp(line, "attr") && it->name) {
			line = strsep(&value, " ");
			for (i = 0; value && i < FACTS; i++)
				if (!strcmp(line, fact_names[i]) && !it->values[i])
					it->values[i] = kstrdup(value, GFP_KERNEL);
		} else if (!strcmp(line, "event") && it->name && it->event_count < EVENTS) {
			it->events[it->event_count++] = kstrdup(value, GFP_KERNEL);
		}
	}
	if (!it->subsystem || !it->name) {
		described_free(it);
		return NULL;
	}
	return it;
}

/* Adds the device `it` describes under `parent`. False when it is not, and holds no device. */
static bool described_add(struct described *it, struct device *parent)
{
	struct platform_device *platform;
	const struct bus_type *bus;

	/* Listed before it is added: its files and its uevent are asked for as it is. */
	if (described_count >= ARRAY_SIZE(described))
		return false;
	if (!strcmp(it->subsystem, "platform")) {
		/* The platform bus is this kernel's own; the device is one of its devices. */
		platform = platform_device_alloc(it->name, PLATFORM_DEVID_NONE);
		if (!platform)
			return false;
		platform->dev.parent = parent;
		platform->dev.type = &fact_type;
		it->dev = &platform->dev;
		described[described_count++] = it;
		if (platform_device_add(platform)) {
			described_count--;
			platform_device_put(platform);
			return false;
		}
		return true;
	}
	bus = bus_named(it->subsystem);
	if (!bus)
		return false;
	device_initialize(&it->own);
	it->own.bus = bus;
	it->own.parent = parent;
	it->own.type = &fact_type;
	it->dev = &it->own;
	if (dev_set_name(&it->own, "%s", it->name)) {
		put_device(&it->own);
		return false;
	}
	described[described_count++] = it;
	if (device_add(&it->own)) {
		described_count--;
		put_device(&it->own);
		return false;
	}
	return true;
}

/* The device of the host's that render node `minor` is part of, shown here, or none. */
static struct device *node_parent(unsigned long minor)
{
	struct device *parent = NULL;
	struct described *it;
	char *text, *at;
	long length;
	unsigned int i, levels = 0;

	text = kmalloc(PAGE_SIZE, GFP_KERNEL);
	if (!text)
		return NULL;
	length = hosted_host->device_facts(minor, text, PAGE_SIZE - 1);
	if (length < 0) {
		kfree(text);
		return NULL;
	}
	text[length] = 0;
	at = text;
	while (at && *at && levels < LEVELS && (it = described_read(&at))) {
		/* A device shown for another node already is the same device. */
		for (i = 0; i < described_count; i++)
			if (!strcmp(described[i]->name, it->name) &&
			    !strcmp(described[i]->subsystem, it->subsystem))
				break;
		if (i < described_count) {
			described_free(it);
			parent = described[i]->dev;
		} else if (described_add(it, parent)) {
			parent = it->dev;
		} else {
			/* Its device, if it had one, was let go of already. */
			described_free(it);
			break;
		}
		levels++;
	}
	kfree(text);
	return parent;
}

/* The minor numbers of the host's nodes, each kept from the cards of this kernel's own. */
static unsigned long node_minors[NODES] __initdata;
static unsigned int node_count __initdata;

/*
 * Keeps a number from the DRM core, which then gives it to no card, now or later. The table is there
 * before the core starts, and the core makes no card before it did.
 */
static int __init number_keep(unsigned long minor)
{
#ifdef CONFIG_DRM
	return xa_insert(&drm_minors_xa, minor, NULL, GFP_KERNEL);
#else
	return 0;
#endif
}

/* Before any card: the DRM core and its drivers start as devices do (device_initcall). */
static int __init numbers_init(void)
{
	unsigned long minors[NODES], count, i;

	count = min_t(unsigned long, hosted_host->device_find(minors, NODES), NODES);
	for (i = 0; i < count; i++) {
		int error = minors[i] > MINORMASK ? -EINVAL : number_keep(minors[i]);

		if (error)
			pr_err("hosted: the host's render node %lu is not shown: %d\n", minors[i], error);
		else
			node_minors[node_count++] = minors[i];
	}
	return 0;
}
arch_initcall(numbers_init);

/* The class "drm": the DRM core's, or this file's where there is none. */
static const struct class * __init nodes_class(void)
{
	int error;

#ifdef CONFIG_DRM
	if (!IS_ERR_OR_NULL(drm_class))
		return drm_class;
#endif
	error = class_register(&node_class);
	return error ? ERR_PTR(error) : &node_class;
}

static int __init node_add(const struct class *class, unsigned long minor)
{
	dev_t number = MKDEV(NODE_MAJOR, minor);
	struct device *dev;
	struct cdev *cdev;
	int error;

	cdev = cdev_alloc();
	if (!cdev)
		return -ENOMEM;
	cdev->owner = THIS_MODULE;
	cdev->ops = &node_fops;
	/*
	 * The one number alone. An open goes to the narrowest range that has its number, so it comes
	 * here and not to the DRM core, whose range is the whole major, whichever was added first.
	 */
	error = cdev_add(cdev, number, 1);
	if (error) {
		kobject_put(&cdev->kobj);
		return error;
	}
	dev = kzalloc(sizeof(*dev), GFP_KERNEL);
	if (!dev) {
		cdev_del(cdev);
		return -ENOMEM;
	}
	device_initialize(dev);
	dev->devt = number;
	dev->class = class;
	dev->type = &node_type;
	dev->parent = node_parent(minor);
	error = dev_set_name(dev, "renderD%lu", minor);
	if (!error)
		error = device_add(dev);
	if (error) {
		put_device(dev);
		cdev_del(cdev);
	}
	return error;
}

/* After the DRM core, which makes the class as it starts. */
static int __init device_init(void)
{
	const struct class *class;
	unsigned int i;

	if (!node_count)
		return 0;
	class = nodes_class();
	if (IS_ERR(class))
		return PTR_ERR(class);
	for (i = 0; i < node_count; i++) {
		int error = node_add(class, node_minors[i]);

		if (error)
			pr_err("hosted: the host's render node %lu is not shown: %d\n", node_minors[i],
			       error);
	}
	return 0;
}
device_initcall_sync(device_init);

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The GPUs of NVIDIA's own driver on the host, for guest processes that compute: the nodes the
 * driver's user-space library opens (/dev/nvidiactl, /dev/nvidia<n>, /dev/nvidia-uvm and those
 * of a divided GPU's parts), where the host's kernel carries out calls of guest processes
 * (kernel/pass.c). The library in the guest is the one of the host's driver.
 *
 * Each open of a node opens the host's in the host's process of this kernel (kernel/device.c),
 * and its maps are the host kernel's maps. The work a program gives a GPU goes through those
 * maps and never comes here. A request is made once by the host's process of the guest process
 * (hosted_device_carry), where its pointers mean the same, after this kernel did what is its own:
 *
 * - A descriptor in the argument is the guest's: for the request it is the process's own
 *   descriptor of the host's file behind it (the `spot`s below).
 * - Memory of the program that the driver keeps for a GPU stays where it is, as the driver
 *   holds the host's pages of it: this kernel holds its own for as long (struct held_memory).
 * - The memory a request reads and writes is there and held until the request is done, as the
 *   host's kernel cannot ask this one for a page of it.
 *
 * Which requests those are is read from the driver's published interface (the headers of
 * NVIDIA's open-gpu-kernel-modules, under the MIT licence). The numbers a program gives its
 * event files are only compared by the driver with each other, so they stay the guest's.
 */

#include <linux/cdev.h>
#include <linux/device.h>
#include <linux/device/class.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/kref.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/mutex.h>
#include <linux/proc_fs.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>

#include <asm/host.h>
#include <asm/host_device.h>
#include <asm/host_table.h>
#include <asm/own.h>
#include <asm/pass.h>
#include <asm/unistd.h>

/* The major version of the host's driver: some arguments changed with it. */
static unsigned int driver_version;

/* The driver's requests (NV_ESC_*), each an ioctl of type 'F'. */
#define REQUEST_TYPE		'F'
#define RM_ALLOC_MEMORY		0x27
#define RM_FREE			0x29
#define RM_CONTROL		0x2a
#define RM_ALLOC		0x2b
#define RM_DUP_OBJECT		0x34
#define RM_VID_HEAP_CONTROL	0x4a
#define RM_MAP_MEMORY		0x4e
#define RM_GET_EVENT_DATA	0x52
#define REGISTER_FD		201
#define XFER_CMD		211
#define EXPORT_TO_DMABUF_FD	217

/* The status in an argument of a request that did what it was asked. */
#define NV_OK			0

/* nv_ioctl_xfer_t: a request whose argument is elsewhere. */
struct xfer {
	u32 command;
	u32 size;
	u64 argument;
};

/* NVOS02_PARAMETERS and the descriptor after it. */
struct alloc_memory {
	u32 client;
	u32 parent;
	u32 object;
	u32 class;
	u32 flags;
	u32 room;
	u64 memory;
	u64 limit;
	u32 status;
	u32 room2;
	s32 fd;
};

#define OS_DESCRIPTOR		0x71	/* NV01_MEMORY_SYSTEM_OS_DESCRIPTOR */

/* NVOS32_PARAMETERS, with what NVOS32_FUNCTION_ALLOC_OS_DESCRIPTOR has in it. */
struct vid_heap {
	u32 client;
	u32 parent;
	u32 function;
	u32 space;
	s16 heap;
	u32 status;
	u64 total;
	u64 free;
	u32 object;
	u32 type;
	u32 flags;
	u32 attributes[2];
	u64 memory;
	u64 limit;
	u32 descriptor_type;
};

#define ALLOC_OS_DESCRIPTOR	27
/* What `memory` is: an address of the program's, or a descriptor of a dmabuf. */
#define OF_ADDRESS		0
#define OF_FILE			4

/* NVOS00_PARAMETERS. */
struct free_object {
	u32 client;
	u32 parent;
	u32 object;
	u32 status;
};

/* NVOS55_PARAMETERS. */
struct dup_object {
	u32 client;
	u32 parent;
	u32 object;
	u32 from_client;
	u32 from_object;
	u32 flags;
	u32 status;
};

/* NVOS54_PARAMETERS. */
struct control {
	u32 client;
	u32 object;
	u32 command;
	u32 flags;
	u64 argument;
	u32 size;
	u32 status;
};

/* What NVOS21_PARAMETERS and NVOS64_PARAMETERS begin with, and what follows in each. */
struct alloc {
	u32 client;
	u32 parent;
	u32 object;
	u32 class;
	u64 argument;
};

#define ALLOC_SHORT		32	/* NVOS21_PARAMETERS, whose status is its last word */
#define ALLOC_STATUS		40	/* the status in NVOS64_PARAMETERS */

/* The classes a client is made of: NV01_ROOT, NV01_ROOT_NON_PRIV and NV01_ROOT_CLIENT. */
static bool is_client(u32 class)
{
	return class == 0 || class == 1 || class == 0x41;
}

/* A place in memory of the program's where a request has a descriptor. */
struct spot {
	/* The place, or 0 when nothing was written there. */
	unsigned long at;
	/* The file there is, held, and the process's own descriptor of the host's file of it. */
	struct file *file;
	long own;
	s32 guest;
};

/* Controls whose argument has a descriptor, and where. */
static const struct {
	u32 command;
	u32 at;
} control_spots[] = {
	{ 0x3d05, 16 },		/* NV0000_CTRL_CMD_OS_UNIX_EXPORT_OBJECT_TO_FD */
	{ 0x3d06, 0 },		/* NV0000_CTRL_CMD_OS_UNIX_IMPORT_OBJECT_FROM_FD */
	{ 0x3d08, 0 },		/* NV0000_CTRL_CMD_OS_UNIX_GET_EXPORT_OBJECT_INFO */
	{ 0x3d0a, 72 },		/* NV0000_CTRL_CMD_OS_UNIX_CREATE_EXPORT_OBJECT_FD */
	{ 0x3d0b, 0 },		/* NV0000_CTRL_CMD_OS_UNIX_EXPORT_OBJECTS_TO_FD */
	{ 0x3d0c, 0 },		/* NV0000_CTRL_CMD_OS_UNIX_IMPORT_OBJECTS_FROM_FD */
	{ 0xfd0104, 8 },	/* NV00FD_CTRL_CMD_ATTACH_GPU */
};

/* Objects made with a node of a divided GPU's part, or of a session's, by class, and where. */
static const struct {
	u32 class;
	u32 at;
} alloc_spots[] = {
	{ 0xf1, 0 },		/* NV_IMEX_SESSION */
	{ 0x77cc, 0 },		/* NV_MNCC_SESSION */
	{ 0xc637, 8 },		/* AMPERE_SMC_PARTITION_REF */
	{ 0xc638, 8 },		/* AMPERE_SMC_EXEC_PARTITION_REF */
};

/*
 * Controls whose argument has pointers to what the driver writes: how many there is room for is
 * the argument's first word, `each` bytes for one, at each of the pointers.
 */
static const struct {
	u32 command;
	u32 each;
	u32 at[3];
} control_lists[] = {
	{ 0x101, 1, { 8, 16, 24 } },	/* NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION */
	{ 0x800201, 4, { 8 } },		/* NV0080_CTRL_CMD_GPU_GET_CLASSLIST */
	{ 0x801102, 1, { 8 } },		/* NV0080_CTRL_CMD_GR_GET_CAPS */
	{ 0x801301, 1, { 8 } },		/* NV0080_CTRL_CMD_FB_GET_CAPS */
	{ 0x801701, 1, { 8 } },		/* NV0080_CTRL_CMD_FIFO_GET_CAPS */
	{ 0x801104, 8, { 8 } },		/* NV0080_CTRL_CMD_GR_GET_INFO */
	{ 0x80170d, 4, { 8, 16 } },	/* NV0080_CTRL_CMD_FIFO_GET_CHANNELLIST */
	{ 0x20800123, 4, { 8 } },	/* NV2080_CTRL_CMD_GPU_GET_ENGINES */
	{ 0x20801201, 8, { 8 } },	/* NV2080_CTRL_CMD_GR_GET_INFO */
	{ 0x20801301, 8, { 8 } },	/* NV2080_CTRL_CMD_FB_GET_INFO */
	{ 0x20801802, 8, { 8 } },	/* NV2080_CTRL_CMD_BUS_GET_INFO */
	{ 0x20800802, 8, { 8 } },	/* NV2080_CTRL_CMD_BIOS_GET_INFO */
};

/* The most a control's argument and a list in it have (RMAPI_PARAM_COPY_MAX_PARAMS_SIZE). */
#define MOST_ARGUMENT		(1UL << 20)

/*
 * The unified memory module's requests, which are numbers of their own (UVM_IOCTL_BASE), that
 * have a descriptor in their argument: where. Its two others with one, UVM_MAP_EXTERNAL_ALLOCATION
 * and those below, are looked at in uvm_spot.
 */
#define UVM_MAP_EXTERNAL	33
#define UVM_TRACKER		56	/* UVM_TOOLS_INIT_EVENT_TRACKER */
#define UVM_READ_MEMORY		62	/* UVM_TOOLS_READ_PROCESS_MEMORY */
#define UVM_WRITE_MEMORY	63	/* UVM_TOOLS_WRITE_PROCESS_MEMORY */
#define UVM_PROCESSORS		64	/* UVM_TOOLS_GET_PROCESSOR_UUID_TABLE */
#define UVM_TRACKER_V2		76
#define UVM_PROCESSORS_V2	77
static const struct {
	u32 command;
	u32 at;
} uvm_spots[] = {
	{ 25, 16 },		/* UVM_REGISTER_GPU_VASPACE */
	{ 27, 16 },		/* UVM_REGISTER_CHANNEL */
	{ 37, 24 },		/* UVM_REGISTER_GPU */
	{ UVM_TRACKER, 44 },
	{ 75, 0 },		/* UVM_MM_INITIALIZE */
	{ UVM_TRACKER_V2, 44 },
	{ 78, 40 },		/* UVM_ALLOC_DEVICE_P2P */
	{ 83, 16 },		/* UVM_IMPORT_DMA_BUF */
};

/* As long as an argument of the module's requests is, and one with an entry for each GPU. */
#define UVM_ARGUMENT		1024
#define UVM_MOST_ARGUMENT	(256 * 36 + 64)
#define UVM_ALLOC_SEMAPHORE_POOL	68

static const struct file_operations nvidia_fops, uvm_fops;

/*
 * The process's own descriptor of the host's file behind the guest's descriptor at `at` stands
 * there for the request. For one that is no file of a device of the host's there is none, and the
 * request has -1, which the driver takes for no descriptor or does not look at: a number of the
 * guest's may be one that the host's process has for a file of its own.
 */
static long spot_fill(struct spot *spot, unsigned long at)
{
	struct file *file;

	spot->file = NULL;
	if (get_user(spot->guest, (s32 __user *)at))
		return -EFAULT;
	if (spot->guest < 0)
		return 0;
	file = hosted_shared_file(spot->guest);
	if (!file) {
		file = fget(spot->guest);
		if (file && file->f_op != &nvidia_fops && file->f_op != &uvm_fops) {
			fput(file);
			file = NULL;
		}
	}
	if (!file) {
		if (put_user(-1, (s32 __user *)at))
			return -EFAULT;
		spot->at = at;
		return 0;
	}
	spot->own = hosted_host->device_give(current->thread.guest, hosted_device_object(file));
	if (spot->own < 0) {
		fput(file);
		return spot->own;
	}
	spot->file = file;
	spot->at = at;
	if (put_user((s32)spot->own, (s32 __user *)at))
		return -EFAULT;
	return 0;
}

/* The argument says the guest's descriptor again, as the guest wrote it. */
static void spot_empty(struct spot *spot)
{
	if (!spot->at)
		return;
	put_user(spot->guest, (s32 __user *)spot->at);
	spot->at = 0;
	if (!spot->file)
		return;
	hosted_host->device_drop(current->thread.guest, spot->own);
	fput(spot->file);
	spot->file = NULL;
}

/*
 * Memory of a program that the driver has for a GPU. The driver holds the host's pages behind it
 * until the object made of it is freed, and what this kernel has them for must not change
 * meanwhile: a page it moved, or gave another process after a fork, would no longer be the one
 * the GPU uses.
 */
struct memory_pages {
	struct kref users;
	/* The next that is held for the same request. */
	struct memory_pages *next;
	bool dirty;
	unsigned long count;
	struct page *pages[];
};

/* An object of the driver's that has such memory: one for each client that has a name for it. */
struct held_memory {
	struct list_head place;
	u32 client;
	u32 parent;
	u32 object;
	struct memory_pages *memory;
};

/* A client of the driver's, which ends with the file it was made on. */
struct client {
	struct list_head place;
	unsigned long object;
	u32 client;
};

static LIST_HEAD(held);
static LIST_HEAD(clients);
static DEFINE_MUTEX(held_lock);

static void pages_free(struct kref *users)
{
	struct memory_pages *memory = container_of(users, struct memory_pages, users);

	unpin_user_pages_dirty_lock(memory->pages, memory->count, memory->dirty);
	kvfree(memory);
}

static void pages_put(struct memory_pages *memory)
{
	if (memory)
		kref_put(&memory->users, pages_free);
}

/*
 * Holds the pages of the program's memory from `at` to `limit` bytes after it, for as long as a
 * device wants them (`longterm`) or for a request. NULL when they are no pages of this kernel's
 * (another device's memory), or not the program's to have used: the driver looks at the address
 * itself then.
 */
static struct memory_pages *pages_hold(unsigned long at, unsigned long limit, bool longterm)
{
	unsigned long start = untagged_addr(at) & PAGE_MASK, end, count, page;
	struct memory_pages *memory;
	bool write;

	if (check_add_overflow(untagged_addr(at), limit, &end))
		return NULL;
	count = (end >> PAGE_SHIFT) - (start >> PAGE_SHIFT) + 1;
	if (count > totalram_pages())
		return ERR_PTR(-ENOMEM);
	memory = kvzalloc(struct_size(memory, pages, count), GFP_KERNEL_ACCOUNT);
	if (!memory)
		return ERR_PTR(-ENOMEM);
	kref_init(&memory->users);
	/* A map the program may only read is held for reading, as the driver does. */
	for (write = true;; write = false) {
		unsigned int flags = (longterm ? FOLL_LONGTERM : 0) | (write ? FOLL_WRITE : 0);
		long more = 0;

		memory->dirty = write;
		while (memory->count < count) {
			more = pin_user_pages_fast(start + (memory->count << PAGE_SHIFT),
						   min_t(unsigned long, count - memory->count,
							 SZ_64K),
						   flags, memory->pages + memory->count);
			if (more <= 0)
				break;
			memory->count += more;
			if (fatal_signal_pending(current)) {
				pages_put(memory);
				return ERR_PTR(-EINTR);
			}
			cond_resched();
		}
		if (memory->count == count)
			break;
		unpin_user_pages(memory->pages, memory->count);
		memory->count = 0;
		if (more == -ENOMEM || !write) {
			pages_put(memory);
			return more == -ENOMEM ? ERR_PTR(-ENOMEM) : NULL;
		}
	}
	for (page = 0; page < count; page++) {
		/*
		 * What the driver keeps comes out of the memory of the host's process of the
		 * program into the kernel's, where it stays when the process ends.
		 */
		if (longterm)
			hosted_page_here(page_address(memory->pages[page]));
		/* The process has it attached, which a page it has not used yet is not. */
		hosted_user_fault(start + (page << PAGE_SHIFT),
				  write ? HOSTED_ACCESS_WRITE : HOSTED_ACCESS_READ, false);
	}
	return memory;
}

/*
 * The `length` bytes at `at`, which a request reads or writes, are there until it is done, as
 * far as they are the program's: the driver says what it says of others.
 */
static void there(struct memory_pages **kept, unsigned long at, unsigned long length)
{
	struct memory_pages *memory;

	if (!at || !length)
		return;
	length = min(length, MOST_ARGUMENT);
	memory = pages_hold(at, length - 1, false);
	/* What is longer than the memory the program has there: the page it begins in. */
	if (!memory && offset_in_page(at) + length > PAGE_SIZE)
		memory = pages_hold(at, 0, false);
	if (IS_ERR_OR_NULL(memory))
		return;
	memory->next = *kept;
	*kept = memory;
}

static void kept_put(struct memory_pages *kept)
{
	while (kept) {
		struct memory_pages *next = kept->next;

		pages_put(kept);
		kept = next;
	}
}

/* The object `object` of `client`, whose parent is `parent`, has `memory` until it is freed. */
static void held_add(u32 client, u32 parent, u32 object, struct memory_pages *memory,
		     struct held_memory *it)
{
	it->client = client;
	it->parent = parent;
	it->object = object;
	it->memory = memory;
	mutex_lock(&held_lock);
	list_add(&it->place, &held);
	mutex_unlock(&held_lock);
}

/* `object` of `client` was freed, with what was made of it; the client itself with all its own. */
static void held_free(u32 client, u32 object)
{
	struct held_memory *it, *next;
	struct client *made, *after;
	LIST_HEAD(gone);

	mutex_lock(&held_lock);
	/* The driver may give its number to another client from now on. */
	if (object == client)
		list_for_each_entry_safe(made, after, &clients, place)
			if (made->client == client) {
				list_del(&made->place);
				kfree(made);
			}
	list_for_each_entry_safe(it, next, &held, place)
		if (it->client == client &&
		    (object == client || it->object == object || it->parent == object))
			list_move(&it->place, &gone);
	mutex_unlock(&held_lock);
	list_for_each_entry_safe(it, next, &gone, place) {
		pages_put(it->memory);
		kfree(it);
	}
}

/* `made` of `client` is another name for what `from` of `from_client` is. */
static void held_dup(const struct dup_object *dup, struct held_memory *other)
{
	struct held_memory *it;

	mutex_lock(&held_lock);
	list_for_each_entry(it, &held, place) {
		if (it->client != dup->from_client || it->object != dup->from_object)
			continue;
		other->client = dup->client;
		other->parent = dup->parent;
		other->object = dup->object;
		other->memory = it->memory;
		kref_get(&other->memory->users);
		list_add(&other->place, &held);
		other = NULL;
		break;
	}
	mutex_unlock(&held_lock);
	kfree(other);
}

/* One request that is made. */
struct request {
	struct file *file;
	/* Its number among the driver's, its argument and how long that is. */
	unsigned int number;
	unsigned long argument;
	unsigned long size;
	struct spot spot;
	/* The memory it reads and writes. */
	struct memory_pages *kept;
	/* What it holds for an object it makes, and room to remember that by. */
	struct memory_pages *memory;
	struct held_memory *held;
	struct client *client;
};

/* Reads the first `size` bytes of the request's argument, where it has as many. */
static long argument_read(const struct request *it, void *to, unsigned long size)
{
	if (it->size < size)
		return -EINVAL;
	return copy_from_user(to, (void __user *)it->argument, size) ? -EFAULT : 0;
}

static long memory_before(struct request *it, unsigned long memory, unsigned long limit)
{
	it->held = kzalloc(sizeof(*it->held), GFP_KERNEL_ACCOUNT);
	if (!it->held)
		return -ENOMEM;
	it->memory = pages_hold(memory, limit, true);
	if (IS_ERR(it->memory)) {
		long error = PTR_ERR(it->memory);

		it->memory = NULL;
		return error;
	}
	return 0;
}

static long control_before(struct request *it)
{
	struct control control;
	unsigned int i, at;
	long error;

	error = argument_read(it, &control, sizeof(control));
	if (error || !control.argument)
		return error;
	there(&it->kept, control.argument, control.size);
	for (i = 0; i < ARRAY_SIZE(control_lists); i++) {
		unsigned long user = control.argument;
		u32 count;

		if (control_lists[i].command != control.command || control.size < 16)
			continue;
		if (get_user(count, (u32 __user *)user))
			return 0;
		for (at = 0; at < ARRAY_SIZE(control_lists[i].at); at++) {
			unsigned long place = control_lists[i].at[at];
			u64 list;

			if (place && place + sizeof(list) <= control.size &&
			    !get_user(list, (u64 __user *)(user + place)))
				there(&it->kept, list, (u64)count * control_lists[i].each);
		}
		return 0;
	}
	for (i = 0; i < ARRAY_SIZE(control_spots); i++)
		if (control_spots[i].command == control.command &&
		    control_spots[i].at + sizeof(s32) <= control.size)
			return spot_fill(&it->spot, control.argument + control_spots[i].at);
	return 0;
}

static long alloc_before(struct request *it)
{
	struct alloc alloc;
	unsigned int i;
	long error;
	u32 size;

	error = argument_read(it, &alloc, sizeof(alloc));
	if (error)
		return error;
	if (is_client(alloc.class)) {
		it->client = kzalloc(sizeof(*it->client), GFP_KERNEL_ACCOUNT);
		if (!it->client)
			return -ENOMEM;
	}
	if (!alloc.argument)
		return 0;
	/* Its length is after the pointer, or after another pointer. */
	if (!get_user(size, (u32 __user *)(it->argument + (it->size == ALLOC_SHORT ? 24 : 32))))
		there(&it->kept, alloc.argument, size ?: sizeof(u64));
	for (i = 0; i < ARRAY_SIZE(alloc_spots); i++)
		if (alloc_spots[i].class == alloc.class)
			return spot_fill(&it->spot, alloc.argument + alloc_spots[i].at);
	return 0;
}

/* What this kernel does before the request is made. */
static long before(struct request *it)
{
	struct alloc_memory memory;
	struct vid_heap heap;
	long error;
	u64 user;

	switch (it->number) {
	case REGISTER_FD:
		return spot_fill(&it->spot, it->argument);
	case EXPORT_TO_DMABUF_FD:
		error = spot_fill(&it->spot, it->argument);
		/* No descriptor asks for a new buffer here: a wrong one does not. */
		return error ?: it->spot.at && !it->spot.file ? -EBADF : 0;
	case RM_MAP_MEMORY:
		return spot_fill(&it->spot, it->argument + 48);
	case RM_ALLOC_MEMORY:
		error = argument_read(it, &memory, offsetofend(struct alloc_memory, fd));
		if (error)
			return error;
		if (memory.class == OS_DESCRIPTOR) {
			error = memory_before(it, memory.memory, memory.limit);
			if (error)
				return error;
		}
		return spot_fill(&it->spot, it->argument + offsetof(struct alloc_memory, fd));
	case RM_VID_HEAP_CONTROL:
		error = argument_read(it, &heap, sizeof(heap));
		if (error || heap.function != ALLOC_OS_DESCRIPTOR)
			return error;
		if (heap.descriptor_type == OF_ADDRESS)
			return memory_before(it, heap.memory, heap.limit);
		if (heap.descriptor_type == OF_FILE)
			return spot_fill(&it->spot,
					 it->argument + offsetof(struct vid_heap, memory));
		return 0;
	case RM_DUP_OBJECT:
		it->held = kzalloc(sizeof(*it->held), GFP_KERNEL_ACCOUNT);
		return it->held ? 0 : -ENOMEM;
	case RM_CONTROL:
		return control_before(it);
	case RM_ALLOC:
		return alloc_before(it);
	case RM_GET_EVENT_DATA:
		/* NVOS41_PARAMETERS begins with where the event goes (NvUnixEvent, 24 bytes). */
		if (!argument_read(it, &user, sizeof(user)))
			there(&it->kept, user, 24);
		return 0;
	}
	return 0;
}

/* What this kernel does once the request was made. */
static void after(struct request *it)
{
	struct alloc_memory memory;
	struct vid_heap heap;
	struct free_object gone;
	struct dup_object dup;
	struct alloc alloc;
	unsigned long at;
	u32 status;

	switch (it->number) {
	case RM_ALLOC_MEMORY:
		if (it->memory && !argument_read(it, &memory, sizeof(memory)) &&
		    memory.status == NV_OK) {
			held_add(memory.client, memory.parent, memory.object, it->memory, it->held);
			it->memory = NULL;
			it->held = NULL;
		}
		break;
	case RM_VID_HEAP_CONTROL:
		if (it->memory && !argument_read(it, &heap, sizeof(heap)) &&
		    heap.status == NV_OK) {
			held_add(heap.client, heap.parent, heap.object, it->memory, it->held);
			it->memory = NULL;
			it->held = NULL;
		}
		break;
	case RM_DUP_OBJECT:
		if (!argument_read(it, &dup, sizeof(dup)) && dup.status == NV_OK) {
			held_dup(&dup, it->held);
			it->held = NULL;
		}
		break;
	case RM_FREE:
		if (!argument_read(it, &gone, sizeof(gone)) && gone.status == NV_OK)
			held_free(gone.client, gone.object);
		break;
	case RM_ALLOC:
		at = it->argument + (it->size == ALLOC_SHORT ? ALLOC_SHORT - 4 : ALLOC_STATUS);
		if (!it->client || argument_read(it, &alloc, sizeof(alloc)) ||
		    get_user(status, (u32 __user *)at) || status != NV_OK)
			break;
		it->client->client = alloc.object;
		it->client->object = hosted_device_object(it->file);
		mutex_lock(&held_lock);
		list_add(&it->client->place, &clients);
		mutex_unlock(&held_lock);
		it->client = NULL;
		break;
	}
}

/*
 * NV_ESC_EXPORT_TO_DMABUF_FD makes a dmabuf when its argument, which begins with a descriptor,
 * has none there, and adds to the one it has: one made comes to this kernel as a file.
 */
static void dmabuf_made(const struct request *it)
{
	s32 __user *at = (s32 __user *)it->argument;
	long number;
	s32 made;

	if (it->spot.file || get_user(made, at) || made < 0)
		return;
	number = hosted_host->device_fetch(current->thread.guest, made);
	if (number < 0 || hosted_shared_descriptor(number, O_CLOEXEC | O_RDWR, at) < 0)
		put_user(-1, at);
}

static long nvidia_ioctl(struct file *file, unsigned int command, unsigned long user)
{
	struct request it = {
		.file = file,
		.number = _IOC_NR(command),
		.argument = user,
		.size = _IOC_SIZE(command),
	};
	struct xfer xfer;
	long result;

	if (_IOC_TYPE(command) != REQUEST_TYPE)
		return -ENOTTY;
	result = hosted_space_held();
	if (result)
		return result;
	there(&it.kept, it.argument, it.size);
	if (it.number == XFER_CMD) {
		if (copy_from_user(&xfer, (void __user *)user, sizeof(xfer)))
			return -EFAULT;
		it.number = xfer.command;
		it.argument = xfer.argument;
		it.size = xfer.size;
		there(&it.kept, it.argument, it.size);
	}
	result = before(&it);
	if (!result) {
		result = hosted_device_carry(hosted_device_object(file), __NR_ioctl, command, user);
		if (result >= 0) {
			if (it.number == EXPORT_TO_DMABUF_FD)
				dmabuf_made(&it);
			after(&it);
		}
	}
	spot_empty(&it.spot);
	kept_put(it.kept);
	pages_put(it.memory);
	kfree(it.held);
	kfree(it.client);
	return result;
}

/* The file closes, and the driver's clients that were made on it end. */
static int nvidia_release(struct inode *inode, struct file *file)
{
	unsigned long object = hosted_device_object(file);
	struct client *it, *next;
	LIST_HEAD(gone);
	int error;

	mutex_lock(&held_lock);
	list_for_each_entry_safe(it, next, &clients, place)
		if (it->object == object)
			list_move(&it->place, &gone);
	mutex_unlock(&held_lock);
	/* The driver lets go of the memory first. */
	error = hosted_device_release(inode, file);
	list_for_each_entry_safe(it, next, &gone, place) {
		held_free(it->client, it->client);
		kfree(it);
	}
	return error;
}

/* Where a request of the unified memory module has a descriptor, or -1. */
static long uvm_spot(unsigned int command)
{
	unsigned int i;

	/* After the attributes of each GPU there may be, 36 bytes each: 32 of them, then 256. */
	if (command == UVM_MAP_EXTERNAL)
		return 24 + 36 * (driver_version >= 550 ? 256 : 32) + 8;
	for (i = 0; i < ARRAY_SIZE(uvm_spots); i++)
		if (uvm_spots[i].command == command)
			return uvm_spots[i].at;
	return -1;
}

/*
 * Memory of a profiler's that the driver writes events or counts to, from the request that says
 * where (UVM_TOOLS_INIT_EVENT_TRACKER_PARAMS) until the file it was made on closes.
 */
struct tracker {
	struct list_head place;
	unsigned long object;
	struct memory_pages *events;
	struct memory_pages *control;
};

static LIST_HEAD(trackers);

/* An event's length, by the request, and the most the driver writes besides them. */
#define EVENT		64
#define EVENT_V2	72
#define CONTROL		512

static void tracker_free(struct tracker *tracker)
{
	if (!tracker)
		return;
	pages_put(tracker->events);
	pages_put(tracker->control);
	kfree(tracker);
}

static struct tracker *tracker_new(unsigned long object, unsigned int command, unsigned long user)
{
	struct tracker *tracker;
	u64 argument[3], length;

	if (copy_from_user(argument, (void __user *)user, sizeof(argument)))
		return ERR_PTR(-EFAULT);
	/* The driver refuses more events than that. */
	if (argument[1] > U32_MAX)
		return NULL;
	tracker = kzalloc(sizeof(*tracker), GFP_KERNEL_ACCOUNT);
	if (!tracker)
		return ERR_PTR(-ENOMEM);
	tracker->object = object;
	length = argument[1] * (command == UVM_TRACKER ? EVENT : EVENT_V2);
	if (length)
		tracker->events = pages_hold(argument[0], length - 1, true);
	if (!IS_ERR(tracker->events))
		tracker->control = pages_hold(argument[2], CONTROL - 1, true);
	if (IS_ERR(tracker->events) || IS_ERR(tracker->control)) {
		long error = IS_ERR(tracker->events) ? PTR_ERR(tracker->events) :
						       PTR_ERR(tracker->control);

		if (IS_ERR(tracker->events))
			tracker->events = NULL;
		tracker->control = NULL;
		tracker_free(tracker);
		return ERR_PTR(error);
	}
	return tracker;
}

static int uvm_release(struct inode *inode, struct file *file)
{
	unsigned long object = hosted_device_object(file);
	struct tracker *it, *next;
	LIST_HEAD(gone);
	int error;

	mutex_lock(&held_lock);
	list_for_each_entry_safe(it, next, &trackers, place)
		if (it->object == object)
			list_move(&it->place, &gone);
	mutex_unlock(&held_lock);
	/* The driver lets go of the memory first. */
	error = hosted_device_release(inode, file);
	list_for_each_entry_safe(it, next, &gone, place)
		tracker_free(it);
	return error;
}

/* The memory that a tool's request has beside its argument, whose first words say where. */
static void uvm_there(struct memory_pages **kept, unsigned int command, unsigned long user)
{
	struct memory_pages *memory;
	u64 argument[2];

	if (copy_from_user(argument, (void __user *)user, sizeof(argument)))
		return;
	if (command == UVM_PROCESSORS || command == UVM_PROCESSORS_V2) {
		/* A 16 byte name for each processor there may be. */
		there(kept, argument[0], (command == UVM_PROCESSORS ? 33 : 257) * 16);
	} else if (argument[1]) {
		memory = pages_hold(argument[0], argument[1] - 1, false);
		if (IS_ERR_OR_NULL(memory))
			return;
		memory->next = *kept;
		*kept = memory;
	}
}

static long uvm_ioctl(struct file *file, unsigned int command, unsigned long user)
{
	long at = uvm_spot(command), result = 0;
	struct memory_pages *kept = NULL;
	struct tracker *tracker = NULL;
	struct spot spot = {};

	result = hosted_space_held();
	if (result)
		return result;
	there(&kept, user, command == UVM_MAP_EXTERNAL || command == UVM_ALLOC_SEMAPHORE_POOL ?
	      UVM_MOST_ARGUMENT : UVM_ARGUMENT);
	switch (command) {
	case UVM_TRACKER:
	case UVM_TRACKER_V2:
		tracker = tracker_new(hosted_device_object(file), command, user);
		if (IS_ERR(tracker)) {
			kept_put(kept);
			return PTR_ERR(tracker);
		}
		break;
	case UVM_READ_MEMORY:
	case UVM_WRITE_MEMORY:
	case UVM_PROCESSORS:
	case UVM_PROCESSORS_V2:
		uvm_there(&kept, command, user);
		break;
	}
	if (at >= 0)
		result = spot_fill(&spot, user + at);
	if (!result)
		result = hosted_device_carry(hosted_device_object(file), __NR_ioctl, command, user);
	spot_empty(&spot);
	kept_put(kept);
	/* A request the driver refused has its pages held until the file closes: nothing else. */
	if (tracker && result >= 0) {
		mutex_lock(&held_lock);
		list_add(&tracker->place, &trackers);
		mutex_unlock(&held_lock);
	} else {
		tracker_free(tracker);
	}
	return result;
}

/* The driver's modules that make nodes, by their names in the host's /proc/devices. */
struct module_nodes {
	const char *name;
	const struct file_operations *fops;
	/* The driver's own major number, or 0 for one the kernel gives. */
	unsigned int major;
	struct cdev cdev;
};

static struct module_nodes modules[] = {
	{ .name = "nvidia", .fops = &nvidia_fops, .major = 195 },
	{ .name = "nvidia-uvm", .fops = &uvm_fops },
	{ .name = "nvidia-caps", .fops = &nvidia_fops },
};

/* The most minor numbers a module's nodes have. */
#define MINORS	4096

/* A node: what the host calls it, and how the guest sees it. */
struct node {
	struct list_head place;
	dev_t dev;
	unsigned long number;
	umode_t mode;
	char *path;
};

static LIST_HEAD(nodes);

static struct node *node_of(dev_t dev)
{
	struct node *node;

	list_for_each_entry(node, &nodes, place)
		if (node->dev == dev)
			return node;
	return NULL;
}

static int nvidia_open(struct inode *inode, struct file *file)
{
	struct node *node = node_of(inode->i_rdev);

	return node ? hosted_device_open(file, node->number) : -ENXIO;
}

/* A child made by fork does not have the driver's memory, which is that of the process it is for. */
static int nvidia_mmap(struct file *file, struct vm_area_struct *vma)
{
	vm_flags_set(vma, VM_DONTCOPY);
	return hosted_device_mmap(file, vma);
}

static const struct file_operations nvidia_fops = {
	.owner		= THIS_MODULE,
	.open		= nvidia_open,
	.unlocked_ioctl	= nvidia_ioctl,
	.poll		= hosted_device_poll,
	.mmap		= nvidia_mmap,
	.llseek		= noop_llseek,
	.release	= nvidia_release,
};

static const struct file_operations uvm_fops = {
	.owner		= THIS_MODULE,
	.open		= nvidia_open,
	.unlocked_ioctl	= uvm_ioctl,
	.poll		= hosted_device_poll,
	.mmap		= nvidia_mmap,
	.llseek		= noop_llseek,
	.release	= uvm_release,
};

/* Each node where the host has it under /dev, with the access it has there. */
static char *nvidia_name(const struct device *dev, umode_t *mode)
{
	struct node *node = node_of(dev->devt);

	if (!node)
		return NULL;
	if (mode)
		*mode = node->mode;
	return kstrdup(node->path, GFP_KERNEL);
}

static const struct class nvidia_class = {
	.name		= "nvidia",
	.devnode	= nvidia_name,
};

/* Has the kernel's own numbers for the nodes of a module. */
static int __init module_init_nodes(struct module_nodes *module)
{
	dev_t dev = MKDEV(module->major, 0);
	int error;

	if (module->major)
		error = register_chrdev_region(dev, MINORS, module->name);
	else
		error = alloc_chrdev_region(&dev, 0, MINORS, module->name);
	if (error)
		return error;
	module->major = MAJOR(dev);
	cdev_init(&module->cdev, module->fops);
	error = cdev_add(&module->cdev, dev, MINORS);
	if (error)
		unregister_chrdev_region(dev, MINORS);
	return error;
}

/* Shows the node that a line of the host's says: "<number> <module> <minor> <access> <path>". */
static int __init node_init(char *line)
{
	unsigned int number, minor, mode, i;
	struct device *made;
	char module[16];
	struct node *node;
	int path = 0;

	if (sscanf(line, "%u %15s %u %o %n", &number, module, &minor, &mode, &path) != 4 || !path ||
	    minor >= MINORS)
		return -EINVAL;
	for (i = 0; i < ARRAY_SIZE(modules); i++)
		if (!strcmp(modules[i].name, module))
			break;
	if (i == ARRAY_SIZE(modules))
		return -EINVAL;
	if (!modules[i].cdev.ops) {
		int error = module_init_nodes(&modules[i]);

		if (error)
			return error;
	}
	node = kzalloc(sizeof(*node), GFP_KERNEL);
	if (!node)
		return -ENOMEM;
	node->path = kstrdup(line + path, GFP_KERNEL);
	if (!node->path) {
		kfree(node);
		return -ENOMEM;
	}
	node->dev = MKDEV(modules[i].major, minor);
	node->number = number;
	node->mode = mode;
	/* The device's name is asked for as it is made. */
	list_add_tail(&node->place, &nodes);
	made = device_create(&nvidia_class, NULL, node->dev, NULL, "%s",
			     strrchr(node->path, '/') ? strrchr(node->path, '/') + 1 : node->path);
	if (IS_ERR(made)) {
		list_del(&node->place);
		kfree(node->path);
		kfree(node);
		return PTR_ERR(made);
	}
	return 0;
}

#ifdef CONFIG_PROC_FS
/* What the driver says of itself in a file: the host's own text, kept as long as this kernel. */
static int note_show(struct seq_file *file, void *unused)
{
	seq_puts(file, file->private);
	return 0;
}

#define NOTES	"driver/nvidia/"

/* The files of /proc/driver/nvidia, each in its folder there. */
static void __init notes_init(void)
{
	char path[96], before[96] = "";
	unsigned long index;

	if (!proc_mkdir("driver/nvidia", NULL))
		return;
	for (index = 0;; index++) {
		char *text = kvmalloc(SZ_64K, GFP_KERNEL), *says, *kept, *at;
		long length;

		if (!text)
			return;
		length = hosted_host->device_note(index, text, SZ_64K - 1);
		if (length < 0) {
			kvfree(text);
			if (length == -EINVAL)
				continue;
			return;
		}
		text[length] = 0;
		says = strchr(text, '\n');
		if (says) {
			*says++ = 0;
			snprintf(path, sizeof(path), NOTES "%s", text);
			/* The files of a folder come after each other: each is made once. */
			for (at = path + strlen(NOTES); (at = strchr(at, '/')); at++) {
				if (!strncmp(path, before, at - path + 1))
					continue;
				*at = 0;
				proc_mkdir(path, NULL);
				*at = '/';
			}
			strscpy(before, path);
			kept = kstrdup(says, GFP_KERNEL);
			if (kept && !proc_create_single_data(path, 0444, NULL, note_show, kept))
				kfree(kept);
		}
		kvfree(text);
	}
}
#else
static void __init notes_init(void)
{
}
#endif

static int __init nvidia_init(void)
{
	char *text, *at, *line;
	long length;
	int error;

	text = kmalloc(SZ_16K, GFP_KERNEL);
	if (!text)
		return -ENOMEM;
	length = hosted_host->device_others(text, SZ_16K - 1);
	if (length <= 0) {
		kfree(text);
		return length;
	}
	text[length] = 0;
	at = text;
	line = strsep(&at, "\n");
	error = kstrtouint(line, 10, &driver_version);
	if (!error)
		error = class_register(&nvidia_class);
	while (!error && (line = strsep(&at, "\n")))
		if (*line && node_init(line))
			pr_warn("nvidia: the host's node is not shown: %s\n", line);
	kfree(text);
	if (!error)
		notes_init();
	return error;
}
device_initcall(nvidia_init);

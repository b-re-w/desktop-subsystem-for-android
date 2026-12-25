/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What arch/hosted/net/graphics_memory.c uses of the kernel, for a program of the build machine:
 * the kernel's names over the C library, and the host's side of the driver's connections as the
 * test plays it (renderer_* below).
 */

#pragma once

#include <errno.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef uint8_t u8;
typedef uint32_t u32;
typedef uint64_t u64;
typedef uint64_t __u64;
typedef uint64_t __le64;
typedef int vm_fault_t;

#define __user
#define __init
#define THIS_MODULE NULL
#define GFP_KERNEL 0
#define PAGE_SHIFT 12
#define PAGE_SIZE 4096UL
#define VM_FAULT_SIGBUS 2
#define VM_SHARED 1
#define VM_DONTEXPAND 2
#define VM_DONTDUMP 4
#define VM_DONTCOPY 8
#define MSG_NOSIGNAL 0x4000
#define MISC_DYNAMIC_MINOR 255
#define U64_MAX UINT64_MAX
#define ENOIOCTLCMD 515

#define READ_ONCE(x) __atomic_load_n(&(x), __ATOMIC_SEQ_CST)
#define WRITE_ONCE(x, value) __atomic_store_n(&(x), value, __ATOMIC_SEQ_CST)
#define smp_mb() __atomic_thread_fence(__ATOMIC_SEQ_CST)
#define smp_rmb() __atomic_thread_fence(__ATOMIC_SEQ_CST)
#define min(a, b) ((a) < (b) ? (a) : (b))
#define min_t(type, a, b) ((type)(a) < (type)(b) ? (type)(a) : (type)(b))
#define DIV_ROUND_UP(n, d) (((n) + (d) - 1) / (d))
#define cpu_to_le64(x) (x)
#define le64_to_cpu(x) (x)
#define pr_info(...) ((void)0)
#define pr_info_ratelimited(...) ((void)0)

/* Errors carried in pointers, as the kernel has them. */
#define ERR_PTR(error) ((void *)(intptr_t)(error))
#define PTR_ERR(pointer) ((long)(intptr_t)(pointer))
#define IS_ERR(pointer) ((uintptr_t)(pointer) >= (uintptr_t)-4095)
#define IS_ERR_OR_NULL(pointer) (!(pointer) || IS_ERR(pointer))

static inline void *kzalloc(size_t size, int flags)
{
	(void)flags;
	return calloc(1, size);
}

#define kfree(at) free(at)
#define kvfree(at) free(at)
#define kvmalloc_array(count, size, flags) calloc(count, size)

struct mutex {
	pthread_mutex_t lock;
};
#define DEFINE_MUTEX(name) struct mutex name = { PTHREAD_MUTEX_INITIALIZER }
#define mutex_lock(mutex) pthread_mutex_lock(&(mutex)->lock)
#define mutex_unlock(mutex) pthread_mutex_unlock(&(mutex)->lock)

/* An XArray: its entries in the order of their indexes. */
struct xarray {
	struct xa_place {
		unsigned long index;
		void *entry;
	} *places;
	size_t count;
};
#define DEFINE_XARRAY(name) struct xarray name
#define xa_mk_value(value) ((void *)(uintptr_t)((value) << 1 | 1))

static inline void xa_init(struct xarray *xa)
{
	memset(xa, 0, sizeof(*xa));
}

/* Where `index` is, or would go. */
static inline size_t xa_where(const struct xarray *xa, unsigned long index)
{
	size_t low = 0, high = xa->count;

	while (low < high) {
		size_t middle = (low + high) / 2;

		if (xa->places[middle].index < index)
			low = middle + 1;
		else
			high = middle;
	}
	return low;
}

static inline void *xa_load(const struct xarray *xa, unsigned long index)
{
	size_t at = xa_where(xa, index);

	return at < xa->count && xa->places[at].index == index ? xa->places[at].entry : NULL;
}

static inline void *xa_store(struct xarray *xa, unsigned long index, void *entry, int flags)
{
	size_t at = xa_where(xa, index);
	void *before;

	(void)flags;
	if (at < xa->count && xa->places[at].index == index) {
		before = xa->places[at].entry;
		xa->places[at].entry = entry;
		return before;
	}
	xa->places = realloc(xa->places, (xa->count + 1) * sizeof(*xa->places));
	memmove(xa->places + at + 1, xa->places + at, (xa->count - at) * sizeof(*xa->places));
	xa->places[at].index = index;
	xa->places[at].entry = entry;
	xa->count++;
	return NULL;
}

static inline int xa_err(void *entry)
{
	return IS_ERR(entry) ? (int)PTR_ERR(entry) : 0;
}

static inline int xa_insert(struct xarray *xa, unsigned long index, void *entry, int flags)
{
	if (xa_load(xa, index))
		return -EBUSY;
	xa_store(xa, index, entry, flags);
	return 0;
}

static inline void *xa_erase(struct xarray *xa, unsigned long index)
{
	size_t at = xa_where(xa, index);
	void *entry;

	if (at == xa->count || xa->places[at].index != index)
		return NULL;
	entry = xa->places[at].entry;
	xa->count--;
	memmove(xa->places + at, xa->places + at + 1, (xa->count - at) * sizeof(*xa->places));
	return entry;
}

static inline void xa_destroy(struct xarray *xa)
{
	free(xa->places);
	xa_init(xa);
}

/* The first entry from `*index` on, and its index. */
static inline void *xa_next_from(const struct xarray *xa, unsigned long *index)
{
	size_t at = xa_where(xa, *index);

	if (at == xa->count)
		return NULL;
	*index = xa->places[at].index;
	return xa->places[at].entry;
}
#define xa_for_each(xa, index, entry) \
	for (index = 0; (entry = xa_next_from(xa, &index)); index++)

struct ida {
	unsigned long used;
};
#define DEFINE_IDA(name) struct ida name

static inline int ida_alloc_max(struct ida *ida, unsigned int most, int flags)
{
	unsigned int number;

	(void)flags;
	for (number = 0; number < 64 && number <= most; number++) {
		if (!(ida->used & 1UL << number)) {
			ida->used |= 1UL << number;
			return (int)number;
		}
	}
	return -ENOSPC;
}

static inline void ida_free(struct ida *ida, unsigned int number)
{
	ida->used &= ~(1UL << number);
}

static inline unsigned long copy_from_user(void *to, const void *from, size_t size)
{
	memcpy(to, from, size);
	return 0;
}
#define copy_to_user(to, from, size) copy_from_user(to, from, size)
#define get_user(value, at) ((value) = *(at), 0)

#define _IOR(type, number, what) ((type) << 8 | (number))
#define _IOW(type, number, what) ((type) << 8 | (number))

/* Mappings of the device, as the test makes them. */
struct page {
	u8 *address;
};
#define page_address(page) ((page)->address)

struct vm_fault;
struct vm_operations_struct {
	vm_fault_t (*fault)(struct vm_fault *vmf);
};
struct vm_area_struct {
	unsigned long vm_start, vm_end, vm_pgoff, vm_flags;
	const struct vm_operations_struct *vm_ops;
	/* The test's: the pages mapped, or NULL once they were taken away. */
	struct page *mapped[64];
};
#define vm_flags_set(vma, flags) ((vma)->vm_flags |= (flags))

struct address_space {
	struct vm_area_struct *mappings[8];
};

static inline int vm_insert_pages(struct vm_area_struct *vma, unsigned long at,
				  struct page **pages, unsigned long *count)
{
	(void)at;
	memcpy(vma->mapped, pages, *count * sizeof(*pages));
	*count = 0;
	return 0;
}

static inline void unmap_mapping_range(struct address_space *mapping, int64_t from, int64_t length,
				       int even_copies)
{
	size_t i, page;

	(void)even_copies;
	for (i = 0; i < 8; i++) {
		struct vm_area_struct *vma = mapping->mappings[i];

		if (!vma)
			continue;
		for (page = 0; page < (vma->vm_end - vma->vm_start) >> PAGE_SHIFT; page++) {
			int64_t at = (int64_t)(vma->vm_pgoff + page) << PAGE_SHIFT;

			if (at >= from && at < from + length)
				vma->mapped[page] = NULL;
		}
	}
}

struct inode;
struct file {
	void *private_data;
	struct address_space *f_mapping;
};
struct file_operations {
	void *owner;
	int (*open)(struct inode *inode, struct file *file);
	int (*release)(struct inode *inode, struct file *file);
	int (*mmap)(struct file *file, struct vm_area_struct *vma);
	long (*unlocked_ioctl)(struct file *file, unsigned int cmd, unsigned long arg);
	long (*compat_ioctl)(struct file *file, unsigned int cmd, unsigned long arg);
};
#define compat_ptr_ioctl NULL
struct miscdevice {
	int minor;
	const char *name;
	const struct file_operations *fops;
	int mode;
};

/* The device the driver registers. */
static struct miscdevice *registered;
static inline int misc_register(struct miscdevice *device)
{
	registered = device;
	return 0;
}
#define device_initcall(call) \
	static void start_driver(void) { (void)call(); }

struct work_struct {
	void (*work)(struct work_struct *work);
};
#define DECLARE_WORK(name, call) struct work_struct name = { call }
#define schedule_work(item) ((item)->work(item))

/*
 * The host's side: one renderer at a time, whose connections are sockets here. What the renderer
 * says waits in its first connection until the driver's reader takes it.
 */
#define HOSTED_SHARE_PIECE (64UL << 10)
#define HOSTED_LINK_SHARED_MOST (256UL << 20)
#define HOSTED_GRAPHICS_MEMORY_LINK "graphics-memory"

struct link_shared {
	u8 *bytes;
	struct page *pages;
};

struct socket {
	u64 said[64][4];	/* the renderer's records */
	size_t next, count;
	bool ended;
	struct link_shared *shared;
};
struct kvec {
	void *iov_base;
	size_t iov_len;
};
struct msghdr {
	int msg_flags;
};

struct renderer {
	u64 id;			/* the region ID it writes in the header */
	struct socket *requests;	/* the connection that carries the table */
	u8 *table;			/* the table's first unit */
	u8 *pieces[16];			/* the pieces it was lent, in order */
	size_t pieces_count;
};

static pthread_mutex_t host_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t host_changed = PTHREAD_COND_INITIALIZER;
/* The renderer that listens, or NULL. */
static struct renderer *listening;
/* Whether the driver's reader waits for a record. */
static bool reader_waits;
/* How many lent memories there are. */
static size_t lent;
static pthread_t reader;

struct task_struct;
static inline struct task_struct *kthread_run(int (*run)(void *), void *data, const char *name)
{
	(void)name;
	/* A thread's function gives a pointer; what the driver's gives is read by nobody. */
	pthread_create(&reader, NULL, (void *(*)(void *))(void *)run, data);
	return (struct task_struct *)&reader;
}

static inline int hosted_link_connect(const char *name, struct socket **made)
{
	if (strcmp(name, HOSTED_GRAPHICS_MEMORY_LINK) || !listening)
		return -ECONNREFUSED;
	*made = calloc(1, sizeof(**made));
	return 0;
}

/* What the host heard of a renderer comes later than the renderer itself: here, never. */
__attribute__((unused)) static bool hosted_link_present(const char *name)
{
	(void)name;
	return false;
}

static inline void sock_release(struct socket *sock)
{
	free(sock);
}

static inline struct link_shared *hosted_link_share(struct socket *sock, unsigned long count)
{
	struct link_shared *shared = calloc(1, sizeof(*shared));
	size_t page, pages = count * HOSTED_SHARE_PIECE / PAGE_SIZE;

	shared->bytes = calloc(count, HOSTED_SHARE_PIECE);
	shared->pages = calloc(pages, sizeof(*shared->pages));
	for (page = 0; page < pages; page++)
		shared->pages[page].address = shared->bytes + page * PAGE_SIZE;
	sock->shared = shared;
	pthread_mutex_lock(&host_lock);
	lent++;
	pthread_mutex_unlock(&host_lock);
	return shared;
}

static inline struct page *hosted_link_piece(struct link_shared *shared, unsigned long index)
{
	return shared->pages + index * (HOSTED_SHARE_PIECE / PAGE_SIZE);
}

static inline int hosted_link_ready(struct page *page)
{
	(void)page;
	return 0;
}

static inline void hosted_link_unshare(struct link_shared *shared)
{
	free(shared->bytes);
	free(shared->pages);
	free(shared);
	pthread_mutex_lock(&host_lock);
	lent--;
	pthread_mutex_unlock(&host_lock);
}

/* The renderer takes a record of the kernel's: the table's, a piece's or an answer. */
static inline int kernel_sendmsg(struct socket *sock, struct msghdr *msg, struct kvec *vec,
				 size_t count, size_t size)
{
	const u64 *record = vec->iov_base;
	const u64 granule = 0x10000, window = 64 << 20;

	(void)msg;
	(void)count;
	pthread_mutex_lock(&host_lock);
	if (listening && record[0] == 1) {
		listening->requests = sock;
		listening->table = sock->shared->bytes;
		memcpy(listening->table, "DSAGRNT3", 8);
		memcpy(listening->table + 8, &listening->id, 8);
		memcpy(listening->table + 16, &window, 8);
		memcpy(listening->table + 24, &granule, 8);
		sock->said[0][0] = 8;
		sock->said[0][1] = window;
		sock->said[0][2] = 1;
		sock->count = 1;
	} else if (listening && record[0] == 2) {
		listening->pieces[listening->pieces_count++] = sock->shared->bytes;
	}
	pthread_mutex_unlock(&host_lock);
	return (int)size;
}

static inline int kernel_recvmsg(struct socket *sock, struct msghdr *msg, struct kvec *vec,
				 size_t count, size_t size, int flags)
{
	int read = 0;

	(void)msg;
	(void)count;
	(void)flags;
	pthread_mutex_lock(&host_lock);
	while (sock->next == sock->count && !sock->ended) {
		reader_waits = true;
		pthread_cond_broadcast(&host_changed);
		pthread_cond_wait(&host_changed, &host_lock);
	}
	reader_waits = false;
	if (sock->next < sock->count) {
		memcpy(vec->iov_base, sock->said[sock->next++], size);
		read = (int)size;
	}
	pthread_mutex_unlock(&host_lock);
	return read;
}

/* The renderer starts, and listens. */
static inline void renderer_starts(struct renderer *renderer, u64 id)
{
	memset(renderer, 0, sizeof(*renderer));
	renderer->id = id;
	listening = renderer;
}

/* The renderer says a record, and the driver has done all of it. */
static inline void renderer_says(struct renderer *renderer, u64 what, u64 a, u64 b, u64 c)
{
	const u64 record[4] = { what, a, b, c };
	struct socket *sock = renderer->requests;

	pthread_mutex_lock(&host_lock);
	memcpy(sock->said[sock->count++], record, sizeof(record));
	reader_waits = false;
	pthread_cond_broadcast(&host_changed);
	while (!reader_waits)
		pthread_cond_wait(&host_changed, &host_lock);
	pthread_mutex_unlock(&host_lock);
}

/* The renderer ends, and the driver has heard so. */
static inline void renderer_ends(struct renderer *renderer)
{
	pthread_mutex_lock(&host_lock);
	listening = NULL;
	renderer->requests->ended = true;
	pthread_cond_broadcast(&host_changed);
	pthread_mutex_unlock(&host_lock);
	pthread_join(reader, NULL);
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A mount of an ext4 that nobody can write has no thread of its own.
 *
 * ext4 makes a workqueue for each mount, for writes into room that was kept for a file. The queue has
 * a thread that only waits, so that such writes go on when there is no memory for another one. Android
 * mounts each of its APEXes, some sixty ext4s on devices that are read-only, and nothing is ever put in
 * their queues: all of them have one here, without such a thread.
 *
 * An ext4 that is mounted to be read, on a device that can be written, may be mounted anew to be written
 * later, so it has its own queue as ever. On a read-only device the kernel refuses that.
 */

#include <linux/kernel.h>
#include <linux/mutex.h>
#include <linux/sched.h>
#include <linux/stdarg.h>
#include <linux/string.h>
#include <linux/workqueue.h>

static struct workqueue_struct *unwritten;
static DEFINE_MUTEX(unwritten_lock);

struct workqueue_struct *__real_alloc_workqueue_noprof(const char *format, unsigned int flags,
						       int most, ...);
struct workqueue_struct *__wrap_alloc_workqueue_noprof(const char *format, unsigned int flags,
						       int most, ...);
void __real_destroy_workqueue(struct workqueue_struct *queue);
void __wrap_destroy_workqueue(struct workqueue_struct *queue);

/* The queue of all ext4s that nobody can write. It stays once there is one. */
static struct workqueue_struct *unwritten_queue(void)
{
	guard(mutex)(&unwritten_lock);
	if (!unwritten)
		WRITE_ONCE(unwritten, __real_alloc_workqueue_noprof("ext4-read-only", WQ_UNBOUND, 1));
	return unwritten;
}

struct workqueue_struct *__wrap_alloc_workqueue_noprof(const char *format, unsigned int flags,
						       int most, ...)
{
	/* Longer than a queue's name can be, so one that is too long is still said to be. */
	char name[64];
	va_list words;

	if (current->thread.fills_read_only && !strcmp(format, "ext4-rsv-conversion"))
		return unwritten_queue();
	va_start(words, most);
	vsnprintf(name, sizeof(name), format, words);
	va_end(words);
	return __real_alloc_workqueue_noprof("%s", flags, most, name);
}

void __wrap_destroy_workqueue(struct workqueue_struct *queue)
{
	if (queue && queue == READ_ONCE(unwritten))
		__flush_workqueue(queue);
	else
		__real_destroy_workqueue(queue);
}

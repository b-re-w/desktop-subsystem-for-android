// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Queues that Linux makes for each of many things which need none of their own.
 *
 * A mount of an ext4 that nobody can write has no thread of its own.
 *
 * ext4 makes a workqueue for each mount, for writes into room that was kept for a file. The queue has
 * a thread that only waits, so that such writes go on when there is no memory for another one. Android
 * mounts each of its APEXes, some sixty ext4s on devices that are read-only, and nothing is ever put in
 * their queues: all of them have one here, without such a thread.
 *
 * An ext4 that is mounted to be read, on a device that can be written, may be mounted anew to be written
 * later, so it has its own queue as ever. On a read-only device the kernel refuses that.
 *
 * All loop devices have one queue. Linux makes one for each, which takes 512 bytes for every processor
 * and one more, and Android has a loop device for each of its APEXes. What they queue is alike, each
 * device orders its own, and one queue has 1024 going on at a time, so none waits for another.
 */

#include <linux/kernel.h>
#include <linux/mutex.h>
#include <linux/sched.h>
#include <linux/stdarg.h>
#include <linux/string.h>
#include <linux/workqueue.h>

static struct workqueue_struct *unwritten, *loops;
static DEFINE_MUTEX(shared_lock);

struct workqueue_struct *__real_alloc_workqueue_noprof(const char *format, unsigned int flags,
						       int most, ...);
struct workqueue_struct *__wrap_alloc_workqueue_noprof(const char *format, unsigned int flags,
						       int most, ...);
void __real_destroy_workqueue(struct workqueue_struct *queue);
void __wrap_destroy_workqueue(struct workqueue_struct *queue);

/*
 * The queue of all of a kind: ext4s that nobody can write, or loop devices. It stays once there is
 * one.
 */
static struct workqueue_struct *shared_queue(struct workqueue_struct **queue, const char *name,
					     unsigned int flags, int most)
{
	guard(mutex)(&shared_lock);
	if (!*queue)
		WRITE_ONCE(*queue, __real_alloc_workqueue_noprof("%s", flags, most, name));
	return *queue;
}

struct workqueue_struct *__wrap_alloc_workqueue_noprof(const char *format, unsigned int flags,
						       int most, ...)
{
	/* Longer than a queue's name can be, so one that is too long is still said to be. */
	char name[64];
	va_list words;

	if (current->thread.fills_read_only && !strcmp(format, "ext4-rsv-conversion"))
		return shared_queue(&unwritten, "ext4-read-only", WQ_UNBOUND, 1);
	if (!strcmp(format, "loop%d"))
		return shared_queue(&loops, "loop", flags, most);
	va_start(words, most);
	vsnprintf(name, sizeof(name), format, words);
	va_end(words);
	return __real_alloc_workqueue_noprof("%s", flags, most, name);
}

void __wrap_destroy_workqueue(struct workqueue_struct *queue)
{
	if (queue && (queue == READ_ONCE(unwritten) || queue == READ_ONCE(loops)))
		__flush_workqueue(queue);
	else
		__real_destroy_workqueue(queue);
}

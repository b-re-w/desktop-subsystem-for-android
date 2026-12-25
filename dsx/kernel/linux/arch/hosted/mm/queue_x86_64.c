// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the kernel's code in a program's compartment has the program's process change in its memory,
 * without leaving the compartment: new pages that the process has for itself, which is what most faults
 * end with, and that pages are not written any more. Everything else goes through the host.
 *
 * A new page's entry says whose it is before the change is queued, so whoever wants its bytes back asks
 * the process for them, by a change of its own. That one waits for the lock of the queue, and is behind
 * this one.
 *
 * The thread may be stopped or ended at any instruction here. Whoever waits for the lock then has the
 * host run it, or go on with what it was at (kernel/lock_wait.c). All that is written here may be
 * written a second time with nothing lost: the entry has what was meant for it, the record is nobody
 * else's before the count says so, and the count is written as a value.
 */

#include <linux/compiler.h>
#include <linux/irqflags.h>
#include <linux/mm_types.h>
#include <linux/sched.h>
#include <linux/spinlock.h>

#include <asm/barrier.h>
#include <asm/host.h>
#include <asm/inside.h>
#include <asm/own.h>
#include <asm/page.h>
#include <asm/processor.h>
#include <asm/queue.h>

#ifdef CONFIG_HOSTED_LOCK_WAIT

/* In its lock: whether the queue takes one more change than the `written` that were queued so far. */
static bool has_room(const struct hosted_queue *queue, unsigned long written)
{
	return READ_ONCE(queue->open) &&
	       written - smp_load_acquire(&queue->applied) < READ_ONCE(queue->capacity);
}

/* Puts that one into the queue. */
static void put(struct hosted_queue *queue, unsigned long written, unsigned long guest,
		unsigned long pages, unsigned long at, unsigned long flags)
{
	struct hosted_change *change = &queue->changes[written % READ_ONCE(queue->capacity)];

	WRITE_ONCE(change->guest, guest);
	WRITE_ONCE(change->pages, pages);
	WRITE_ONCE(change->at, at);
	WRITE_ONCE(change->flags, flags);
	/* Whoever sees the count finds the change. */
	smp_store_release(&queue->written, written + 1);
}

unsigned long hosted_queue_own(struct mm_struct *mm, unsigned long guest, unsigned long pages,
			       unsigned long at, unsigned int access)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	/* The host counts from 0, and the kernel's numbers for the same spaces are one higher. */
	unsigned long space = mm->context.space - 1;
	unsigned long flags, written, done = 0;

	if (!hosted_is_inside() || mm != current->mm)
		return 0;
	/* These bring what is touched below as well. With the lock it would not come (asm/door.h). */
	if (!READ_ONCE(queue->open) || !hosted_page_fresh(at))
		return 0;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	arch_spin_lock(&queue->turn);
	written = READ_ONCE(queue->written);
	if (has_room(queue, written)) {
		while (done < pages &&
		       hosted_page_goes(at + (done << PAGE_SHIFT), space, guest + (done << PAGE_SHIFT)))
			done++;
		if (done)
			put(queue, written, guest, done, at,
			    access | HOSTED_CHANGE_MAP | HOSTED_CHANGE_OWN |
				    (at >> PAGE_SHIFT) << HOSTED_CHANGE_SLOT);
	}
	arch_spin_unlock(&queue->turn);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

bool hosted_queue_read_only(struct mm_struct *mm, unsigned long guest, unsigned long pages)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags, written;
	bool done;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open))
		return false;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	arch_spin_lock(&queue->turn);
	written = READ_ONCE(queue->written);
	done = has_room(queue, written);
	if (done)
		put(queue, written, guest, pages, 0, HOSTED_CHANGE_READ_ONLY);
	arch_spin_unlock(&queue->turn);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

bool hosted_queue_waits(struct mm_struct *mm)
{
	const struct hosted_queue *queue = (const struct hosted_queue *)mm->context.queue;

	return hosted_is_inside() && READ_ONCE(queue->open) &&
	       READ_ONCE(queue->applied) != READ_ONCE(queue->written);
}

#endif

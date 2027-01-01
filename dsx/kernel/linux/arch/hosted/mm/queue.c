// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the kernel's code in a program's compartment has the program's process change in its memory,
 * without leaving the compartment (asm/change_queue.h): new pages that the process has for itself, what may
 * be done with those it has, and that pages are not written any more. Everything else goes through the host.
 */

#include <linux/compiler.h>
#include <linux/irqflags.h>
#include <linux/mm_types.h>
#include <linux/sched.h>
#include <linux/sizes.h>
#include <linux/spinlock.h>

#include <asm/barrier.h>
#include <asm/direct.h>
#include <asm/door.h>
#include <asm/host.h>
#include <asm/inside.h>
#include <asm/own.h>
#include <asm/page.h>
#include <asm/processor.h>
#include <asm/queue.h>
#include <asm/spent.h>

#ifdef CONFIG_HOSTED_LOCK_WAIT

#define HOSTED_QUEUE_CODE
#include <asm/change_queue.h>

unsigned long hosted_queue_own(struct mm_struct *mm, unsigned long guest, unsigned long pages,
			       unsigned long at, unsigned int access)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	/* The host counts from 0, and the kernel's numbers for the same spaces are one higher. */
	unsigned long space = mm->context.space - 1;
	unsigned long flags, done = 0, at_once = 0;
	struct hosted_beside beside = {
		.at = mm->context.room_at,
		.guest = mm->context.room_guest,
		.entry = mm->context.room_entry,
	};
	/* New ones that this thread just took of its process's piece of them (mm/own.c). */
	bool of_room = at >= current->thread.room_from &&
		       at + (pages << PAGE_SHIFT) <= current->thread.room_to &&
		       access == (HOSTED_ACCESS_READ | HOSTED_ACCESS_WRITE);
	bool told = of_room && beside.at &&
		    beside.at >> HOSTED_WHOLE_SHIFT == at >> HOSTED_WHOLE_SHIFT &&
		    beside.at >> HOSTED_WHOLE_SHIFT ==
			    (at + (pages << PAGE_SHIFT) - 1) >> HOSTED_WHOLE_SHIFT;
	bool written = access == (HOSTED_ACCESS_READ | HOSTED_ACCESS_WRITE);
	bool lost = false;

	if (!hosted_is_inside() || mm != current->mm)
		return 0;
	/* These bring what is touched below as well. With the lock it would not come (asm/door.h). */
	if (!READ_ONCE(queue->open) || !hosted_page_may_go(at, space, guest)) {
		hosted_spent_queued(queue, space, guest, pages, at, 0);
		return 0;
	}
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	if (told) {
		done = hosted_queue_at_once(queue, space, guest, pages, at, access, &beside, &lost);
		at_once = lost ? done - 1 : done;
		WRITE_ONCE(mm->context.room_entry, beside.entry);
	}
	/* One that it has and is to write now, as after a fork or an mprotect(). */
	if (!done && written && hosted_page_stays(at, space, guest)) {
		done = hosted_queue_written(queue, space, guest, pages, at, access);
		at_once = done;
	}
	if (done < pages)
		done += hosted_queue_new(queue, space, guest + (done << PAGE_SHIFT), pages - done,
					 at + (done << PAGE_SHIFT), access);
	/* The process hears of the piece with its first page, and once more where that one's entry changed. */
	if (of_room && done > at_once && (lost || !told)) {
		beside.at = at + ((done - 1) << PAGE_SHIFT);
		beside.guest = guest + ((done - 1) << PAGE_SHIFT);
		if (~beside.at & ((1UL << HOSTED_WHOLE_SHIFT) - PAGE_SIZE) &&
		    hosted_queue_whole(queue, beside.guest, beside.at,
				       READ_ONCE(mm->context.room_used))) {
			WRITE_ONCE(mm->context.room_entry, 0);
			WRITE_ONCE(mm->context.room_guest, beside.guest);
			WRITE_ONCE(mm->context.room_at, beside.at);
		}
	}
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	hosted_spent_queued(queue, space, guest, pages, at, done);
	hosted_spent_at_once(at_once);
	/* It could not be told of them as the thread left with the lock (hosted_pages_behind()). */
	if (!hosted_is_inside())
		hosted_pages_behind();
	return done;
}

/* hosted_queue_takes(), and this processor forgets what it took: the kernel's code goes by the same entries. */
static bool takes(struct hosted_queue *queue, unsigned long guest, unsigned long pages, bool all)
{
#ifdef CONFIG_HOSTED_X86_64
	if (!hosted_queue_takes(queue, guest, pages, all))
		return false;
	hosted_direct_forget(HOSTED_DIRECT_TOLD);
	return true;
#else
	return false;
#endif
}

bool hosted_queue_read_only(struct mm_struct *mm, unsigned long guest, unsigned long pages, bool files,
			    bool *holds)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags;
	bool done;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open))
		return false;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	done = !files && takes(queue, guest, pages, false);
	*holds = done;
	if (!done)
		done = hosted_queue_no_writes(queue, guest, pages);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

bool hosted_queue_unmap(struct mm_struct *mm, unsigned long guest, unsigned long pages)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags;
	bool done;

	if (!hosted_is_inside() || mm != current->mm || guest < door->takes_from ||
	    guest + (pages << PAGE_SHIFT) > door->takes_to || !READ_ONCE(queue->open))
		return false;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	/* Before the page goes that says it: others of its piece go to the program after it. */
	if (mm->context.room_at && !mm->context.room_entry && !hosted_queue_behind(queue))
		mm->context.room_entry = hosted_entry_of_room(mm->context.room_guest);
	done = takes(queue, guest, pages, true) || hosted_queue_nothing(queue, guest, pages);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

bool hosted_queue_drop(struct mm_struct *mm, unsigned long at, unsigned long pages)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags;
	bool done;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open))
		return false;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	done = hosted_queue_gone(queue, at, pages);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

/*
 * What an entry says that leads to the process's page at `at`, where it has room for its piece, or 0. The piece, the
 * address of the page that says so and what that one's entry said belong together: another thread of the process
 * may go on to its next piece at any time.
 */
static unsigned long entry_in_room(struct mm_struct *mm, unsigned long at, bool *told)
{
	unsigned long entry = 0;

	spin_lock(&mm->context.lock);
	*told = mm->context.room_at && mm->context.room_at >> HOSTED_WHOLE_SHIFT == at >> HOSTED_WHOLE_SHIFT;
	if (*told) {
		entry = mm->context.room_entry;
		/* What is at that address is the page of the piece once all that was queued is applied. */
		if (!entry && !hosted_queue_waits(mm))
			entry = hosted_entry_of_room(mm->context.room_guest);
		if (entry)
			entry += at - mm->context.room_at;
	}
	spin_unlock(&mm->context.lock);
	return entry;
}

bool hosted_queue_fill(struct mm_struct *mm, unsigned long at, unsigned long from, bool *begun)
{
	unsigned long entry;
	bool told;

	*begun = false;
	if (mm != current->mm)
		return false;
	entry = entry_in_room(mm, at, &told);
	/* The process was told of the piece just before, with the page that this call filled first. */
	if (!entry && told && hosted_queue_waits(mm) && hosted_ring(HOSTED_RINGS_CHANGES)) {
		/* The copy that this call queued is made with all the others. */
		if (!hosted_queue_waits(mm))
			WRITE_ONCE(current->thread.door.owes, 0);
		entry = entry_in_room(mm, at, &told);
	}
	return entry && hosted_direct_fill(from, entry, begun);
}

bool hosted_queue_fill_of_kernels(struct mm_struct *mm, unsigned long guest, unsigned long at, const void *from,
				  bool *begun, bool *there)
{
	unsigned long entry;
	bool told;

	*begun = false;
	*there = false;
	if (mm != current->mm || !hosted_is_inside())
		return false;
	entry = entry_in_room(mm, at, &told);
	if (!entry && !told) {
		/* The process says what its entry is once the page is somewhere, and the one place it may be is its own. */
		spin_lock(&mm->context.lock);
		*there = hosted_queue_own(mm, guest, 1, at, HOSTED_ACCESS_READ | HOSTED_ACCESS_WRITE) == 1;
		spin_unlock(&mm->context.lock);
		if (!*there)
			return false;
	}
	if (!entry && hosted_queue_waits(mm) && !hosted_ring(HOSTED_RINGS_CHANGES))
		return false;
	if (!entry)
		entry = entry_in_room(mm, at, &told);
	return entry && hosted_direct_fill_of_kernels(from, entry, begun);
}

void hosted_queue_makes_way(struct mm_struct *mm, unsigned long guest)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	bool known = true, taken = false;
	unsigned long flags;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open))
		return;
	spin_lock(&mm->context.lock);
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	/* The page that says where the room is goes last (hosted_queue_unmap()). */
	if (IS_ENABLED(CONFIG_HOSTED_X86_64) && (mm->context.room_guest != guest || mm->context.room_entry))
		known = hosted_queue_clears(queue, guest, &taken);
#ifdef CONFIG_HOSTED_X86_64
	if (taken)
		hosted_direct_forget(HOSTED_DIRECT_TOLD);
#endif
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	if (!known)
		hosted_host->space_unmap(mm->context.space, guest, 1);
	spin_unlock(&mm->context.lock);
}

bool hosted_queue_copy(struct mm_struct *mm, unsigned long at, unsigned long from)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags;
	bool done;

	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open))
		return false;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	done = hosted_queue_copied(queue, at, from);
	/*
	 * The bytes are those of this call. The program may write others to `from` as soon as it goes on, and what
	 * is queued would wait until somebody touches the new page.
	 */
	if (done)
		WRITE_ONCE(door->owes, 1);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

bool hosted_queue_show(struct mm_struct *mm, unsigned long guest, unsigned long pages, unsigned long at,
		       unsigned int access)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags;
	bool done;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open))
		return false;
	/* And this one the piece of the page, which the process then has for the kernel's code as well. */
	(void)READ_ONCE(*(const unsigned long *)__va(at));
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	done = hosted_queue_shows(queue, guest, pages, at, access);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

bool hosted_queue_has_file(struct mm_struct *mm, unsigned long name)
{
	const struct hosted_queue *queue = (const struct hosted_queue *)mm->context.queue;

	return hosted_is_inside() && mm == current->mm && READ_ONCE(queue->open) &&
	       hosted_queue_handle(queue, name);
}

bool hosted_queue_copy_file(struct mm_struct *mm, unsigned long at, unsigned long from)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long flags, name, byte;
	bool done;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || !READ_ONCE(queue->open) ||
	    !hosted_place_file(from, &name, &byte))
		return false;
	local_irq_save(flags);
	WRITE_ONCE(door->turn, 1);
	done = hosted_queue_copied_file(queue, at, name, byte);
	WRITE_ONCE(door->turn, 0);
	local_irq_restore(flags);
	return done;
}

unsigned long hosted_queue_file(struct mm_struct *mm, unsigned long guest, unsigned long pages,
				unsigned long at, unsigned int access)
{
	struct hosted_queue *queue = (struct hosted_queue *)mm->context.queue;
	struct hosted_door *door = &current->thread.door;
	unsigned long done = 0;

	/* As above, the look brings the queue. */
	if (!hosted_is_inside() || mm != current->mm || (access & HOSTED_ACCESS_WRITE) ||
	    !READ_ONCE(queue->open))
		return 0;
	while (done < pages) {
		unsigned long here = at + (done << PAGE_SHIFT), name, from, next, further, flags;
		/* To the end of what the host shows with it. */
		unsigned long many = min(pages - done, (SZ_64K - here % SZ_64K) >> PAGE_SHIFT);
		bool queued;

		if (!hosted_place_file(here, &name, &from))
			break;
		/* Pieces of a file that lie side by side here may be far apart in it. */
		while (done + many < pages &&
		       hosted_place_file(here + (many << PAGE_SHIFT), &next, &further) &&
		       next == name && further == from + (many << PAGE_SHIFT))
			many += min(pages - done - many, SZ_64K >> PAGE_SHIFT);
		local_irq_save(flags);
		WRITE_ONCE(door->turn, 1);
		queued = hosted_queue_of_file(queue, name, guest + (done << PAGE_SHIFT), many, from, access);
		WRITE_ONCE(door->turn, 0);
		local_irq_restore(flags);
		if (!queued)
			break;
		done += many;
	}
	return done;
}

bool hosted_queue_waits(struct mm_struct *mm)
{
	const struct hosted_queue *queue = (const struct hosted_queue *)mm->context.queue;

	return hosted_is_inside() && hosted_queue_behind(queue);
}

#endif

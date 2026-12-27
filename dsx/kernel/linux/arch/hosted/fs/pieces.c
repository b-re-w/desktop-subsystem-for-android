// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Files of the host whose pages the kernel uses as they are in the host's cache.
 *
 * The host shows the pages 64 KiB at a time (places.c), when the first of them is asked for, and
 * they stay shown until the file is not used any more: nobody says when the last use of one is
 * over, and the memory is the host's cache, which it takes back without asking. What stays is the
 * records of the pages.
 *
 * What a file holds may come to the host's disk only once somebody asks for it, a piece at a time
 * (file_comes). Whoever needs a piece that is not there sleeps until the host says that it came or that it
 * does not (HOSTED_IRQ_PIECES), and can be ended meanwhile. It has no lock of the file's then, so nobody
 * else waits for that piece who does not need it. A program's page fault has the lock of its address space,
 * which every other thread of it may need: the fault ends without the piece, lets go of the lock, waits,
 * and is made once more, as for a page of any file that has to be read first.
 */

#define pr_fmt(fmt) "hosted_file: " fmt

#include <linux/atomic.h>
#include <linux/dax.h>
#include <linux/err.h>
#include <linux/file.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/printk.h>
#include <linux/sched/signal.h>
#include <linux/wait.h>

#include <asm/host.h>
#include <asm/spent.h>

#include "pieces.h"
#include "places.h"

/* How often the host said that a piece came or did not, and who waits for the next time. */
static atomic_t pieces_told;
static DECLARE_WAIT_QUEUE_HEAD(pieces_wait);

void hosted_pieces_interrupt(void)
{
	atomic_inc(&pieces_told);
	wake_up_all(&pieces_wait);
}

/* What a task that handles a fault found missing, and asked for. */
struct pieces_wanted {
	struct pieces *pieces;
	u64 at, length;
	unsigned long asked;
};

/* Whether these bytes are there: 1, or 0 when some are asked for now, or an error. */
static int pieces_look(struct pieces *pieces, u64 at, u64 length, unsigned long *asked)
{
	u64 began = hosted_spent_now();
	long ready = hosted_host->file_ready(pieces->open, at, length, asked);

	if (ready > 1)
		hosted_spent_compared(ready - 1, began);
	return ready > 0 ? 1 : ready;
}

static int pieces_await(struct pieces *pieces, u64 at, u64 length, unsigned long asked)
{
	might_sleep();
	for (;;) {
		/* Read before the host looks at the file: what it tells of later is counted after this. */
		int told = atomic_read_acquire(&pieces_told);
		int ready = pieces_look(pieces, at, length, &asked);

		if (ready)
			return ready < 0 ? ready : 0;
		if (wait_event_killable(pieces_wait, atomic_read(&pieces_told) != told))
			return -EINTR;
	}
}

int pieces_ready(struct pieces *pieces, u64 at, u64 length)
{
	return pieces->come ? pieces_await(pieces, at, length, 0) : 0;
}

void pieces_start(struct pieces *pieces, unsigned long open, unsigned long pages,
		  const char *name)
{
	pieces->open = open;
	pieces->pages = pages;
	pieces->name = name;
	pieces->come = false;
	xa_init(&pieces->shown);
	mutex_init(&pieces->showing);
}

/* Has the host show piece `number`, and returns its place, or an error. */
static long piece_show(struct pieces *pieces, unsigned long number)
{
	long place = place_take();
	long shown;
	int error;

	if (place < 0) {
		pr_err_ratelimited("%s: no place to show bytes %lu to %lu of its file in: %ld\n",
				   pieces->name, number << PIECE_SHIFT,
				   (number + 1) << PIECE_SHIFT, place);
		return place;
	}
	shown = hosted_host->file_show(pieces->open, (unsigned long)pieces,
				       number << PIECE_SHIFT, place_at(place), false);
	if (shown <= 0) {
		pr_err_ratelimited("%s: the host does not show bytes %lu to %lu of its file: %ld\n",
				   pieces->name, number << PIECE_SHIFT,
				   (number + 1) << PIECE_SHIFT, shown);
		place_give(place);
		return shown ?: -EIO;
	}
	error = -EIO;
	/* Less than the file had when it was opened: somebody else made it shorter. */
	if (shown >> PAGE_SHIFT >= min(PIECE_PAGES, pieces->pages - number * PIECE_PAGES))
		error = xa_err(xa_store(&pieces->shown, number, xa_mk_value(place), GFP_NOFS));
	else
		pr_err_ratelimited("%s: the host shows %ld bytes from byte %lu of its file, fewer than it had there\n",
				   pieces->name, shown, number << PIECE_SHIFT);
	if (error) {
		hosted_host->file_hide(place_at(place));
		place_give(place);
		return error;
	}
	return place;
}

static long piece_place(struct pieces *pieces, unsigned long number)
{
	void *entry = xa_load(&pieces->shown, number);
	long place;

	if (entry)
		return xa_to_value(entry);
	if (pieces->come) {
		struct pieces_wanted *wanted = current->thread.pieces_wanted;
		u64 at = (u64)number << PIECE_SHIFT;
		u64 end = min(at + SZ_64K, (u64)pieces->pages << PAGE_SHIFT);
		int error;

		if (wanted) {
			unsigned long asked = 0;

			error = pieces_look(pieces, at, end - at, &asked);
			if (!error) {
				*wanted = (struct pieces_wanted){ pieces, at, end - at, asked };
				return -EAGAIN;
			}
			error = min(error, 0);
		} else {
			error = pieces_ready(pieces, at, end - at);
		}
		if (error)
			return error;
	}
	mutex_lock(&pieces->showing);
	entry = xa_load(&pieces->shown, number);
	place = entry ? xa_to_value(entry) : piece_show(pieces, number);
	mutex_unlock(&pieces->showing);
	return place;
}

long pieces_access(struct pieces *pieces, pgoff_t page, void **address, unsigned long *pfn)
{
	unsigned long within = page % PIECE_PAGES;
	unsigned long at;
	long place;

	if (page >= pieces->pages)
		return -ERANGE;
	place = piece_place(pieces, page / PIECE_PAGES);
	if (place < 0)
		return place;
	at = place_at(place) + (within << PAGE_SHIFT);
	if (address)
		*address = __va(at);
	if (pfn)
		*pfn = at >> PAGE_SHIFT;
	return min(PIECE_PAGES - within, pieces->pages - page);
}

void pieces_end(struct pieces *pieces)
{
	unsigned long number;
	void *entry;

	xa_for_each(&pieces->shown, number, entry) {
		hosted_host->file_hide(place_at(xa_to_value(entry)));
		place_give(xa_to_value(entry));
	}
	xa_destroy(&pieces->shown);
}

#ifdef CONFIG_FS_DAX
/*
 * A program's page fault in a file whose file system uses the host's own pages (--wrap in the Makefile). The
 * first time it does not wait for a piece with the locks it has. It holds the program's file instead, and with it
 * the mount and the disk, for as long as it waits.
 */
vm_fault_t __real_dax_iomap_fault(struct vm_fault *vmf, unsigned int order, unsigned long *pfn, int *error,
				  const struct iomap_ops *operations);
vm_fault_t __wrap_dax_iomap_fault(struct vm_fault *vmf, unsigned int order, unsigned long *pfn, int *error,
				  const struct iomap_ops *operations);
vm_fault_t __wrap_dax_iomap_fault(struct vm_fault *vmf, unsigned int order, unsigned long *pfn, int *error,
				  const struct iomap_ops *operations)
{
	struct pieces_wanted wanted = {}, *before = current->thread.pieces_wanted;
	unsigned int flags = vmf->flags;
	struct file *file;
	vm_fault_t fault;

	if (!fault_flag_allow_retry_first(flags) || flags & FAULT_FLAG_RETRY_NOWAIT)
		return __real_dax_iomap_fault(vmf, order, pfn, error, operations);
	current->thread.pieces_wanted = &wanted;
	fault = __real_dax_iomap_fault(vmf, order, pfn, error, operations);
	current->thread.pieces_wanted = before;
	if (!wanted.pieces || !(fault & VM_FAULT_ERROR))
		return fault;
	file = get_file(vmf->vma->vm_file);
	release_fault_lock(vmf);
	/* When it does not come the fault that is made next asks once more, and says so then. */
	pieces_await(wanted.pieces, wanted.at, wanted.length, wanted.asked);
	fput(file);
	return VM_FAULT_RETRY;
}
#endif

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Files of the host in a process's memory: those of its folders (folder.c), and those that hold what plain
 * files of the guest's own do (plain.c).
 *
 * The pages are the host's own cache of the file, so there is one copy of it whoever uses it.
 * The host shows them behind the kernel's physical memory, where the kernel has them as the
 * pages of a device: with a record each, but never to hand out for anything else. They are
 * shown 64 KiB at a time, a piece, which is the least the host shows, when a program first
 * touches one.
 *
 * The host shortens no file, and is not sure to have written all of it to the disk, while a
 * program has its pages. So both take the pages away first. They come back when they are next
 * touched, as a page that was never there would.
 *
 * With the last mapping of a file of the host's folders the host has it back. A plain file stays shown: a script or a
 * container starts the same few programs again and again, and each would have every piece of its file shown anew, after
 * a wait for the program before to be gone. What stays takes no memory for what the file holds, which is in the host's
 * cache whether or not it is shown. It takes the records of its pages, 1 KiB for a piece, and a few words. So there are
 * at most STAY_PIECES pieces of STAY_FILES files, those that were mapped last, and none once the guest rests. A file
 * that is written in memory, or that grew since, does not stay, as the host learns of that with its last page.
 *
 * A page is at rest with a count of 0, as a file system on a device that is memory has it, and
 * whoever drops the last hold on it wakes those who wait at it.
 */

#include <linux/mm.h>
#include <linux/pagemap.h>
#include <linux/rmap.h>
#include <linux/spinlock.h>
#include <linux/uaccess.h>
#include <linux/wait_bit.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/tlbflush.h>
#include <asm/walks.h>

#include "places.h"
#include "shown.h"

/*
 * What is known of a piece that is shown, in one word of the file's xarray: its place, whether
 * it may be written, and how many pages it has, fewer than PIECE_PAGES at the file's end.
 */
#define PIECE_WRITE	(PIECE_PAGES << 1)
#define PIECE_PLACE	(PIECE_PAGES << 2)
/* The host's disk has room for all of a piece, on its word in `pieces`. */
#define PIECE_HAS_ROOM	XA_MARK_1

/* As many files, and pieces of them, stay shown with no program that has them mapped. */
#define STAY_FILES	64
#define STAY_PIECES	1024

/*
 * The files that stay shown, the one that was mapped last first. Some may be mapped again by now. An inode takes itself
 * out before it goes, so one that is here is there for as long as the lock is held.
 */
static struct staying {
	struct inode *inode;
	struct shown_file *of;
} staying[STAY_FILES];
static unsigned int staying_count;
static DEFINE_SPINLOCK(staying_lock);

/* The files that may stay, by the place of each piece that is shown of them. */
static DEFINE_XARRAY(places_shown);

static atomic_long_t pieces_asked = ATOMIC_LONG_INIT(0);

unsigned long shown_pieces_asked(void)
{
	return atomic_long_read(&pieces_asked);
}

static unsigned long piece_pages(unsigned long piece)
{
	return piece & (PIECE_WRITE - 1);
}

static struct page *piece_page(unsigned long piece)
{
	return pfn_to_page(place_at(piece / PIECE_PLACE) >> PAGE_SHIFT);
}

/* Has the host show piece `number` of the file. The word for it, or 0 with `error` set. */
static unsigned long piece_make(struct shown_file *of, struct file *file, pgoff_t number, bool write,
				int *error)
{
	struct inode *inode = file_inode(file);
	long open = of->ops->open(file), place, shown;
	unsigned long piece, at;

	if (open < 0) {
		*error = open;
		return 0;
	}
	place = place_take();
	if (place < 0) {
		*error = place;
		return 0;
	}
	atomic_long_inc(&pieces_asked);
	shown = hosted_host->file_show(open, (unsigned long)inode, number << PIECE_SHIFT, place_at(place),
				       write);
	if (shown <= 0) {
		place_give(place);
		*error = shown ?: -EIO;
		return 0;
	}
	piece = place * PIECE_PLACE | (write ? PIECE_WRITE : 0) | shown >> PAGE_SHIFT;
	for (at = 0; at < piece_pages(piece); at++) {
		struct folio *folio = page_folio(piece_page(piece) + at);

		folio->mapping = inode->i_mapping;
		folio->index = number * PIECE_PAGES + at;
	}
	*error = xa_err(xa_store(&of->pieces, number, xa_mk_value(piece), GFP_KERNEL));
	if (*error) {
		hosted_host->file_hide(place_at(place));
		place_give(place);
		return 0;
	}
	if (write)
		WRITE_ONCE(of->written, true);
	if (of->ops->stayed) {
		if (!of->count)
			WRITE_ONCE(of->mixed, false);
		if (write)
			WRITE_ONCE(of->mixed, true);
		/* Without a note of it the kernel's code in a compartment does not know the place, and leaves it. */
		xa_store(&places_shown, place, of, GFP_KERNEL);
	}
	WRITE_ONCE(of->count, of->count + 1);
	return piece;
}

/* Piece `number` of the file, shown now if it was not. The caller has the invalidate lock. */
static unsigned long piece_get(struct shown_file *of, struct file *file, pgoff_t number, bool write,
			       int *error)
{
	unsigned long piece = xa_to_value(xa_load(&of->pieces, number) ?: xa_mk_value(0));

	if (piece)
		return piece;
	mutex_lock(&of->showing);
	piece = xa_to_value(xa_load(&of->pieces, number) ?: xa_mk_value(0));
	if (!piece)
		piece = piece_make(of, file, number, write, error);
	mutex_unlock(&of->showing);
	return piece;
}

enum wait { WAIT_NOT, WAIT_KILLABLE, WAIT_ALWAYS };

/*
 * Hides a piece that no process has in its tables any more, once nobody holds a page of it: a
 * task that reads or writes one for another, or a pipe. -EBUSY when that is not now.
 */
static int piece_hide(struct shown_file *of, pgoff_t number, unsigned long piece,
		      enum wait wait)
{
	struct page *page = piece_page(piece);
	unsigned long at;
	int error = 0;

	for (at = 0; at < piece_pages(piece); at++, page++) {
		if (!page_ref_count(page))
			continue;
		if (wait == WAIT_NOT)
			return -EBUSY;
		if (wait == WAIT_ALWAYS)
			wait_var_event(page, !page_ref_count(page));
		else
			error = wait_var_event_killable(page, !page_ref_count(page));
		if (error)
			return -EINTR;
	}
	page = piece_page(piece);
	for (at = 0; at < piece_pages(piece); at++)
		page_folio(page + at)->mapping = NULL;
	xa_erase(&of->pieces, number);
	xa_erase(&places_shown, piece / PIECE_PLACE);
	WRITE_ONCE(of->count, of->count - 1);
	hosted_host->file_hide(place_at(piece / PIECE_PLACE));
	place_give(piece / PIECE_PLACE);
	return 0;
}

static int let_go(struct shown_file *of, struct address_space *mapping, enum wait wait)
{
	unsigned long number;
	bool left = false;
	void *entry;

	if (xa_empty(&of->pieces))
		return 0;
	unmap_mapping_range(mapping, 0, 0, 0);
	xa_for_each(&of->pieces, number, entry) {
		int error = piece_hide(of, number, xa_to_value(entry), wait);

		if (error == -EINTR)
			return error;
		left |= error;
	}
	if (!left)
		WRITE_ONCE(of->written, false);
	return 0;
}

int shown_let_go(struct shown_file *shown, struct address_space *mapping, bool wait)
{
	return let_go(shown, mapping, wait ? WAIT_KILLABLE : WAIT_NOT);
}

/* With the lock. */
static unsigned int pieces_stay(void)
{
	unsigned int at, pieces = 0;

	for (at = 0; at < staying_count; at++)
		pieces += READ_ONCE(staying[at].of->count);
	return pieces;
}

unsigned int shown_pieces_stay(void)
{
	unsigned int pieces;

	spin_lock(&staying_lock);
	pieces = pieces_stay();
	spin_unlock(&staying_lock);
	return pieces;
}

/* Takes the file at `at` out of those that stay. With the lock. */
static void stays_not(unsigned int at)
{
	staying_count--;
	memmove(staying + at, staying + at + 1, (staying_count - at) * sizeof(*staying));
}

void shown_let_go_at_end(struct shown_file *shown, struct address_space *mapping)
{
	unsigned int at;

	/* One without a piece may be here as well: they went as it was cut. */
	if (shown->ops && shown->ops->stayed) {
		spin_lock(&staying_lock);
		for (at = 0; at < staying_count; at++)
			if (staying[at].inode == mapping->host) {
				stays_not(at);
				break;
			}
		spin_unlock(&staying_lock);
	}
	let_go(shown, mapping, WAIT_ALWAYS);
}

void shown_once(struct shown_file *shown)
{
	xa_init(&shown->pieces);
	mutex_init(&shown->showing);
}

void shown_begin(struct shown_file *shown, const struct shown_operations *ops)
{
	shown->ops = ops;
	shown->written = false;
	shown->mixed = false;
	shown->count = 0;
}

/*
 * Page `pgoff` of the file is to be shown, to be written if `write`, and the piece it is in is
 * not: it was shown when the file was shorter, or only to be read. It is shown anew.
 */
static int piece_renew(struct shown_file *of, struct address_space *mapping, pgoff_t pgoff, bool write)
{
	pgoff_t number = pgoff / PIECE_PAGES;
	int error = 0;
	void *entry;

	filemap_invalidate_lock(mapping);
	entry = xa_load(&of->pieces, number);
	if (entry) {
		unsigned long piece = xa_to_value(entry);

		if (pgoff % PIECE_PAGES >= piece_pages(piece) ||
		    (write && !(piece & PIECE_WRITE))) {
			unmap_mapping_pages(mapping, number * PIECE_PAGES, PIECE_PAGES, false);
			error = piece_hide(of, number, piece, WAIT_KILLABLE);
		}
	}
	filemap_invalidate_unlock(mapping);
	return error;
}

/* Whether the file has page `pgoff`. The host is asked when it had not, if the file may have grown there. */
static bool has_page(struct shown_file *of, struct file *file, pgoff_t pgoff)
{
	struct inode *inode = file_inode(file);

	return pgoff < DIV_ROUND_UP(i_size_read(inode), PAGE_SIZE) ||
	       (of->ops->refresh && !of->ops->refresh(file) &&
		pgoff < DIV_ROUND_UP(i_size_read(inode), PAGE_SIZE));
}

/* A page of its own for a process that writes what nobody else is to see. */
static vm_fault_t give_copy(struct vm_fault *vmf, struct page *page)
{
	vm_fault_t fault;

	/* The host reads the page from the disk here, which can fail. */
	if (hosted_copy_mc(page_address(vmf->cow_page), page_address(page), PAGE_SIZE))
		return VM_FAULT_SIGBUS;
	__SetPageUptodate(vmf->cow_page);
	fault = finish_fault(vmf);
	return fault ?: VM_FAULT_DONE_COW;
}

/*
 * Puts the pages of `piece`, which has page `pgoff` of the file, in the process's tables where `vma` has room
 * for them: from `*start` to `*end`. The answer is that of page `pgoff`.
 */
static vm_fault_t enter_pages(struct vm_area_struct *vma, pgoff_t pgoff, unsigned long piece, bool write,
			      unsigned long *begins, unsigned long *ends)
{
	pgoff_t first = ALIGN_DOWN(pgoff, PIECE_PAGES);
	pgoff_t from = max(first, vma->vm_pgoff);
	pgoff_t to = min(first + piece_pages(piece), vma->vm_pgoff + vma_pages(vma));
	unsigned long start = vma->vm_start + ((from - vma->vm_pgoff) << PAGE_SHIFT);
	vm_fault_t answer = VM_FAULT_SIGBUS;
	pgoff_t at;

	for (at = from; at < to; at++) {
		struct vm_fault one = {
			.vma = vma,
			.address = start + ((at - from) << PAGE_SHIFT),
		};
		struct page *page = piece_page(piece) + (at - first);
		vm_fault_t fault;

		page_ref_inc(page);
		fault = vmf_insert_page_mkwrite(&one, page, write);
		put_page(page);
		if (at == pgoff)
			answer = fault;
	}
	*begins = start;
	*ends = start + ((to - from) << PAGE_SHIFT);
	return answer;
}

/*
 * Shows the pieces of the file behind `to`, `more` bytes at the most, for a program that reads it from one end
 * to the other, and puts them in its tables. Returns where that ends. The host reads what it does not have
 * from its disk before, in as few parts as the pieces lie together. What cannot come now is asked for when it
 * is touched.
 */
static unsigned long give_ahead(struct vm_area_struct *vma, struct shown_file *of, unsigned long to,
				unsigned long more)
{
	pgoff_t first = linear_page_index(vma, to), pages, pgoff;
	pgoff_t size = DIV_ROUND_UP(i_size_read(file_inode(vma->vm_file)), PAGE_SIZE);
	unsigned long run = 0, length = 0, begins, end = to;
	int error = 0;

	if (first >= size)
		return to;
	pages = min(more >> PAGE_SHIFT, size - first);
	for (pgoff = first; pgoff < first + pages && !fatal_signal_pending(current); pgoff += PIECE_PAGES) {
		unsigned long piece = piece_get(of, vma->vm_file, pgoff / PIECE_PAGES, false, &error), at;

		if (!piece || pgoff % PIECE_PAGES)
			break;
		at = place_at(piece / PIECE_PLACE);
		if (length && at != run + length) {
			hosted_host->file_soon(run, length);
			length = 0;
		}
		if (!length)
			run = at;
		length += piece_pages(piece) << PAGE_SHIFT;
	}
	if (length)
		hosted_host->file_soon(run, length);
	pages = min(pages, pgoff - first);
	for (pgoff = first; pgoff < first + pages; pgoff += PIECE_PAGES) {
		unsigned long piece = xa_to_value(xa_load(&of->pieces, pgoff / PIECE_PAGES) ?:
						  xa_mk_value(0));

		if (!piece || (enter_pages(vma, pgoff, piece, false, &begins, &end) & VM_FAULT_ERROR))
			break;
	}
	return end;
}

/*
 * Gives the process the pages of `piece` and attaches them. A fault costs far more than a page, so all of
 * them come with the one that was touched, and more of the file when it is read in order (mm/walks.c).
 */
static vm_fault_t give_pages(struct vm_fault *vmf, struct shown_file *of, unsigned long piece)
{
	struct vm_area_struct *vma = vmf->vma;
	bool write = vmf->flags & FAULT_FLAG_WRITE;
	unsigned long start, to, end, more = 0;
	vm_fault_t answer = enter_pages(vma, vmf->pgoff, piece, write, &start, &to);

	end = to;
	/* A piece that is to be written is shown another way, and needs room on the disk. */
	if (!(piece & PIECE_WRITE) && !write && !(answer & VM_FAULT_ERROR))
		more = hosted_walk_reads(vma, start, to);
	if (more) {
		end = give_ahead(vma, of, to, more);
		hosted_walk_read(vma->vm_mm, to, end);
	}
	hosted_space_sync(vma->vm_mm, start, end);
	return answer;
}

/*
 * Has the host's disk have room for the piece that page `pgoff` is in, once for as long as it is shown:
 * nobody can be told later that there is none. No process may write to a page of it before that. The caller
 * has the invalidate lock shared.
 */
static int piece_room(struct shown_file *of, struct file *file, pgoff_t pgoff)
{
	pgoff_t number = pgoff / PIECE_PAGES;
	int error = 0;

	if (xa_get_mark(&of->pieces, number, PIECE_HAS_ROOM))
		return 0;
	mutex_lock(&of->showing);
	if (!xa_get_mark(&of->pieces, number, PIECE_HAS_ROOM)) {
		error = of->ops->room(file, number * PIECE_PAGES);
		if (!error)
			xa_set_mark(&of->pieces, number, PIECE_HAS_ROOM);
	}
	mutex_unlock(&of->showing);
	return error;
}

static vm_fault_t pages_bring(struct vm_fault *vmf, bool changes)
{
	const vm_flags_t shared = VM_SHARED | VM_MAYWRITE;
	struct vm_area_struct *vma = vmf->vma;
	struct shown_file *of = vma->vm_private_data;
	struct file *file = vma->vm_file;
	struct inode *inode = file_inode(file);
	struct address_space *mapping = inode->i_mapping;
	/* Shown for this from the start, though only read so far: it would be shown anew later. */
	bool write = (vma->vm_flags & shared) == shared;
	pgoff_t within = vmf->pgoff % PIECE_PAGES;
	int tries;

	/* A second time when the piece was shown for less; more often only if the file shrinks. */
	for (tries = 0; tries < 3; tries++) {
		unsigned long piece;
		int error = 0;

		if (!has_page(of, file, vmf->pgoff))
			return VM_FAULT_SIGBUS;
		filemap_invalidate_lock_shared(mapping);
		/* Whoever takes the folder away waits for this lock on each file after it said so. */
		if (of->ops->is_gone && of->ops->is_gone(inode)) {
			filemap_invalidate_unlock_shared(mapping);
			return VM_FAULT_SIGBUS;
		}
		piece = piece_get(of, file, vmf->pgoff / PIECE_PAGES, write, &error);
		if (piece && within < piece_pages(piece) && (!write || (piece & PIECE_WRITE))) {
			vm_fault_t fault;

			error = changes ? piece_room(of, file, vmf->pgoff) : 0;
			if (error)
				fault = vmf_error(error);
			else if (vmf->cow_page)
				fault = give_copy(vmf, piece_page(piece) + within);
			else
				fault = give_pages(vmf, of, piece);
			filemap_invalidate_unlock_shared(mapping);
			return fault;
		}
		filemap_invalidate_unlock_shared(mapping);
		if (!piece)
			return error == -ENOMEM ? VM_FAULT_OOM : VM_FAULT_SIGBUS;
		/* The task is to end: it does when it would touch the page again. */
		if (piece_renew(of, mapping, vmf->pgoff, write))
			return VM_FAULT_NOPAGE;
	}
	return VM_FAULT_SIGBUS;
}

static vm_fault_t pages_fault(struct vm_fault *vmf)
{
	struct vm_area_struct *vma = vmf->vma;
	struct shown_file *of = vma->vm_private_data;
	struct super_block *sb = file_inode(vma->vm_file)->i_sb;
	vm_fault_t fault;
	int error;

	if (!of->ops->room || !(vma->vm_flags & VM_SHARED) || !(vmf->flags & FAULT_FLAG_WRITE))
		return pages_bring(vmf, false);
	sb_start_pagefault(sb);
	error = of->ops->begin(vma->vm_file);
	fault = error ? vmf_error(error) : pages_bring(vmf, true);
	sb_end_pagefault(sb);
	return fault;
}

/*
 * Takes the file that was mapped the longest ago out, if there are too many of them or `all` go. NULL when none does.
 * Its file system is not taken down before the caller lets go of `sb`->s_umount. One that is on its way down has its
 * files go by itself.
 */
static struct inode *stays_no_more(bool all, struct shown_file **of, struct super_block **sb)
{
	struct inode *inode = NULL;
	unsigned int at, pieces;

	spin_lock(&staying_lock);
	pieces = pieces_stay();
	while (!inode && staying_count && (all || pieces > STAY_PIECES || staying_count == STAY_FILES)) {
		at = staying_count - 1;
		*of = staying[at].of;
		*sb = staying[at].inode->i_sb;
		if (!down_read_trylock(&(*sb)->s_umount))
			break;
		inode = igrab(staying[at].inode);
		pieces -= min(pieces, READ_ONCE((*of)->count));
		stays_not(at);
		/* It is on its way out, and lets go of its pieces itself. */
		if (!inode)
			up_read(&(*sb)->s_umount);
	}
	spin_unlock(&staying_lock);
	return inode;
}

static void stay_no_more(bool all)
{
	struct super_block *sb;
	struct shown_file *of;
	struct inode *inode;

	while ((inode = stays_no_more(all, &of, &sb))) {
		filemap_invalidate_lock(inode->i_mapping);
		if (!mapping_mapped(inode->i_mapping))
			let_go(of, inode->i_mapping, WAIT_NOT);
		filemap_invalidate_unlock(inode->i_mapping);
		of->ops->stayed(inode);
		iput(inode);
		up_read(&sb->s_umount);
		cond_resched();
	}
}

static void too_many(struct work_struct *work)
{
	stay_no_more(false);
}
static DECLARE_WORK(leaving, too_many);

void hosted_shown_rest(void)
{
	stay_no_more(true);
}

/*
 * The last mapping of the file ended: whether it stays shown. The caller has the mapping's invalidate lock. The ones
 * that are too many go a moment later, where nobody waits for that.
 */
static bool stays(struct shown_file *of, struct inode *inode)
{
	unsigned int at;
	bool many;

	if (!of->ops->stayed || of->mixed)
		return false;
	spin_lock(&staying_lock);
	for (at = 0; at < staying_count; at++)
		if (staying[at].inode == inode)
			break;
	/* The work that makes room has yet to come. */
	if (at == STAY_FILES) {
		spin_unlock(&staying_lock);
		queue_work(system_unbound_wq, &leaving);
		return false;
	}
	if (at == staying_count)
		staying_count++;
	memmove(staying + 1, staying, at * sizeof(*staying));
	staying[0] = (struct staying){ .inode = inode, .of = of };
	many = pieces_stay() > STAY_PIECES || staying_count == STAY_FILES;
	spin_unlock(&staying_lock);
	if (many)
		queue_work(system_unbound_wq, &leaving);
	return true;
}

/* With the last mapping of the file the host has it back, to do with as it likes, unless it stays shown. */
static void pages_close(struct vm_area_struct *vma)
{
	struct shown_file *of = vma->vm_private_data;
	struct address_space *mapping = file_inode(vma->vm_file)->i_mapping;

	if (xa_empty(&of->pieces))
		return;
	filemap_invalidate_lock(mapping);
	if (!mapping_mapped(mapping) && !stays(of, mapping->host))
		shown_let_go(of, mapping, false);
	filemap_invalidate_unlock(mapping);
}

/* A page that was only read so far is about to be written, in a file whose system wants to know. */
static vm_fault_t pages_written(struct vm_fault *vmf)
{
	struct shown_file *of = vmf->vma->vm_private_data;
	struct file *file = vmf->vma->vm_file;
	struct inode *inode = file_inode(file);
	int error;

	sb_start_pagefault(inode->i_sb);
	error = of->ops->begin(file);
	if (!error) {
		filemap_invalidate_lock_shared(inode->i_mapping);
		/* A piece that is not there any more is brought again, and has its room then. */
		if (xa_load(&of->pieces, vmf->pgoff / PIECE_PAGES))
			error = piece_room(of, file, vmf->pgoff);
		filemap_invalidate_unlock_shared(inode->i_mapping);
	}
	sb_end_pagefault(inode->i_sb);
	return error ? vmf_error(error) : 0;
}

static const struct vm_operations_struct pages_vm_operations = {
	.fault	= pages_fault,
	.close	= pages_close,
};

static const struct vm_operations_struct pages_told_vm_operations = {
	.fault		= pages_fault,
	.close		= pages_close,
	.pfn_mkwrite	= pages_written,
};

const struct address_space_operations shown_pages_operations = {
	/* What is written is in the host's cache already, which the host writes to the disk. */
	.dirty_folio	= noop_dirty_folio,
};

bool hosted_shown_reads(const struct vm_area_struct *vma)
{
	const vm_flags_t shared = VM_SHARED | VM_MAYWRITE;
	const struct shown_file *of = vma->vm_private_data;

	return (vma->vm_ops == &pages_told_vm_operations || vma->vm_ops == &pages_vm_operations) &&
	       of->ops->stayed && (vma->vm_flags & shared) != shared;
}

struct page *hosted_shown_page(const struct vm_area_struct *vma, pgoff_t index)
{
	struct shown_file *of = vma->vm_private_data;
	unsigned long piece = xa_to_value(xa_load(&of->pieces, index / PIECE_PAGES) ?: xa_mk_value(0));

	if (!piece || index % PIECE_PAGES >= piece_pages(piece) || !has_page(of, vma->vm_file, index))
		return NULL;
	return piece_page(piece) + index % PIECE_PAGES;
}

/*
 * A process has one handle for the kernel's name of a file, and is given another with a file that grew or that is
 * written in memory: which of them has a page nobody but the host knows then.
 */
bool hosted_shown_place(unsigned long at, unsigned long *name, unsigned long *from)
{
	const struct shown_file *of = xa_load(&places_shown, (at - place_at(0)) >> HOSTED_PIECE_SHIFT);
	const struct folio *folio;

	if (at < place_at(0) || !of || READ_ONCE(of->mixed))
		return false;
	folio = page_folio(pfn_to_page(at >> PAGE_SHIFT));
	/* As piece_make() has the host show it. */
	*name = (unsigned long)folio->mapping->host;
	*from = (folio->index << PAGE_SHIFT) + offset_in_page(at);
	return true;
}

int shown_mmap(struct shown_file *shown, struct vm_area_struct *vma)
{
	/* A host that cannot show files. */
	if (!places_exist())
		return -ENODEV;
	vma->vm_private_data = shown;
	vma->vm_ops = shown->ops->room ? &pages_told_vm_operations : &pages_vm_operations;
	return 0;
}

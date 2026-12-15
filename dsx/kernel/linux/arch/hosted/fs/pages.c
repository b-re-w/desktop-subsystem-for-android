// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Files of the host's folders in a process's memory.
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
 * A page is at rest with a count of 0, as a file system on a device that is memory has it, and
 * whoever drops the last hold on it wakes those who wait at it.
 */

#include <linux/bitmap.h>
#include <linux/memremap.h>
#include <linux/mm.h>
#include <linux/pagemap.h>
#include <linux/rmap.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/wait_bit.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/tlbflush.h>

#include "folder.h"

#define PIECE_SHIFT	16
#define PIECE_PAGES	(1UL << (PIECE_SHIFT - PAGE_SHIFT))

/*
 * Places for pieces are made a chunk at a time, with the records of their pages: 64 bytes for
 * a page of 4096. Making one has the whole kernel wait for a moment, so it is not smaller than
 * the kernel keeps records for anyway.
 */
#define CHUNK_SIZE	(1UL << SECTION_SIZE_BITS)
#define CHUNK_PIECES	(CHUNK_SIZE >> PIECE_SHIFT)

struct chunk {
	struct dev_pagemap pages;
	DECLARE_BITMAP(used, CHUNK_PIECES);
	unsigned int count;
};

/* The chunks by where they are, marked when a place in them is free. */
static DEFINE_XARRAY_ALLOC(chunks);
#define HAS_PLACE	XA_MARK_1
static DEFINE_MUTEX(chunks_lock);

/* Where the chunks begin: after memory, where a record of a section can begin. */
static unsigned long chunks_at(void)
{
	return ALIGN(hosted_host->memory_size, CHUNK_SIZE);
}

static unsigned long chunks_most(void)
{
	unsigned long end = hosted_host->memory_size + hosted_host->file_room;

	return end > chunks_at() ? (end - chunks_at()) / CHUNK_SIZE : 0;
}

static struct chunk *chunk_make(unsigned long *index)
{
	unsigned long most = chunks_most();
	struct chunk *chunk;
	void *made;
	int error;
	u32 id;

	if (!most)
		return ERR_PTR(-ENOMEM);
	chunk = kzalloc(sizeof(*chunk), GFP_KERNEL);
	if (!chunk)
		return ERR_PTR(-ENOMEM);
	error = xa_alloc(&chunks, &id, chunk, XA_LIMIT(0, most - 1), GFP_KERNEL);
	if (error) {
		kfree(chunk);
		return ERR_PTR(-ENOMEM);
	}
	chunk->pages.type = MEMORY_DEVICE_FS_DAX;
	chunk->pages.nr_range = 1;
	chunk->pages.range.start = chunks_at() + id * CHUNK_SIZE;
	chunk->pages.range.end = chunk->pages.range.start + CHUNK_SIZE - 1;
	made = memremap_pages(&chunk->pages, NUMA_NO_NODE);
	if (IS_ERR(made)) {
		xa_erase(&chunks, id);
		kfree(chunk);
		return ERR_CAST(made);
	}
	xa_set_mark(&chunks, id, HAS_PLACE);
	*index = id;
	return chunk;
}

/* A place that nothing is shown in, as its number from the first chunk's first, or an error. */
static long place_take(void)
{
	/* To make room, the kernel might end an inode, which gives back places. */
	unsigned int flags = memalloc_nofs_save();
	unsigned long index = 0;
	struct chunk *chunk;
	unsigned long place;

	mutex_lock(&chunks_lock);
	chunk = xa_find(&chunks, &index, ULONG_MAX, HAS_PLACE);
	if (!chunk)
		chunk = chunk_make(&index);
	if (IS_ERR(chunk)) {
		mutex_unlock(&chunks_lock);
		memalloc_nofs_restore(flags);
		return PTR_ERR(chunk);
	}
	place = find_first_zero_bit(chunk->used, CHUNK_PIECES);
	__set_bit(place, chunk->used);
	if (++chunk->count == CHUNK_PIECES)
		xa_clear_mark(&chunks, index, HAS_PLACE);
	mutex_unlock(&chunks_lock);
	memalloc_nofs_restore(flags);
	return index * CHUNK_PIECES + place;
}

/* The last chunk that nothing is in, out of reach of place_take, or NULL if it is the only one. */
static struct chunk *chunk_spare(unsigned long *index)
{
	struct chunk *chunk, *spare = NULL;
	unsigned long at, empty = 0;

	mutex_lock(&chunks_lock);
	xa_for_each_marked(&chunks, at, chunk, HAS_PLACE) {
		if (chunk->count)
			continue;
		empty++;
		spare = chunk;
		*index = at;
	}
	if (empty < 2)
		spare = NULL;
	else
		xa_clear_mark(&chunks, *index, HAS_PLACE);
	mutex_unlock(&chunks_lock);
	return spare;
}

/*
 * Gives back the records of the chunks that nothing is in, but for one to use next. Each takes
 * tens of milliseconds, so nobody who needs a place is kept waiting for it: the chunk keeps its
 * number until its records are gone, and no other is made where it is.
 */
static void chunks_shrink(struct work_struct *work)
{
	unsigned int flags = memalloc_nofs_save();
	struct chunk *chunk;
	unsigned long index = 0;

	while ((chunk = chunk_spare(&index))) {
		memunmap_pages(&chunk->pages);
		xa_erase(&chunks, index);
		kfree(chunk);
	}
	memalloc_nofs_restore(flags);
}
static DECLARE_WORK(shrink, chunks_shrink);

static void place_give(unsigned long place)
{
	unsigned long index = place / CHUNK_PIECES;
	struct chunk *chunk;

	mutex_lock(&chunks_lock);
	chunk = xa_load(&chunks, index);
	__clear_bit(place % CHUNK_PIECES, chunk->used);
	xa_set_mark(&chunks, index, HAS_PLACE);
	/* Whoever unmaps a file does not wait for that. */
	if (!--chunk->count)
		schedule_work(&shrink);
	mutex_unlock(&chunks_lock);
}

static unsigned long place_at(unsigned long place)
{
	return chunks_at() + (place << PIECE_SHIFT);
}

/*
 * What is known of a piece that is shown, in one word of the file's xarray: its place, whether
 * it may be written, and how many pages it has, fewer than PIECE_PAGES at the file's end.
 */
#define PIECE_WRITE	(PIECE_PAGES << 1)
#define PIECE_PLACE	(PIECE_PAGES << 2)

static unsigned long piece_pages(unsigned long piece)
{
	return piece & (PIECE_WRITE - 1);
}

static struct page *piece_page(unsigned long piece)
{
	return pfn_to_page(place_at(piece / PIECE_PLACE) >> PAGE_SHIFT);
}

/* Has the host show piece `number` of the file. The word for it, or 0 with `error` set. */
static unsigned long piece_make(struct file *file, pgoff_t number, bool write, int *error)
{
	struct inode *inode = file_inode(file);
	struct folder_inode *folder = folder_inode(inode);
	long place = place_take();
	unsigned long piece, at;
	long shown;

	if (place < 0) {
		*error = place;
		return 0;
	}
	shown = hosted_host->file_show((unsigned long)file->private_data, (unsigned long)inode,
				       number << PIECE_SHIFT, place_at(place), write);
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
	*error = xa_err(xa_store(&folder->pieces, number, xa_mk_value(piece), GFP_KERNEL));
	if (*error) {
		hosted_host->file_hide(place_at(place));
		place_give(place);
		return 0;
	}
	if (write)
		WRITE_ONCE(folder->written, true);
	return piece;
}

/* Piece `number` of the file, shown now if it was not. The caller has the invalidate lock. */
static unsigned long piece_get(struct file *file, pgoff_t number, bool write, int *error)
{
	struct folder_inode *folder = folder_inode(file_inode(file));
	unsigned long piece = xa_to_value(xa_load(&folder->pieces, number) ?: xa_mk_value(0));

	if (piece)
		return piece;
	mutex_lock(&folder->showing);
	piece = xa_to_value(xa_load(&folder->pieces, number) ?: xa_mk_value(0));
	if (!piece)
		piece = piece_make(file, number, write, error);
	mutex_unlock(&folder->showing);
	return piece;
}

enum wait { WAIT_NOT, WAIT_KILLABLE, WAIT_ALWAYS };

/*
 * Hides a piece that no process has in its tables any more, once nobody holds a page of it: a
 * task that reads or writes one for another, or a pipe. -EBUSY when that is not now.
 */
static int piece_hide(struct folder_inode *folder, pgoff_t number, unsigned long piece,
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
	xa_erase(&folder->pieces, number);
	hosted_host->file_hide(place_at(piece / PIECE_PLACE));
	place_give(piece / PIECE_PLACE);
	return 0;
}

static int let_go(struct inode *inode, enum wait wait)
{
	struct folder_inode *folder = folder_inode(inode);
	unsigned long number;
	bool left = false;
	void *entry;

	if (xa_empty(&folder->pieces))
		return 0;
	unmap_mapping_range(inode->i_mapping, 0, 0, 0);
	xa_for_each(&folder->pieces, number, entry) {
		int error = piece_hide(folder, number, xa_to_value(entry), wait);

		if (error == -EINTR)
			return error;
		left |= error;
	}
	if (!left)
		WRITE_ONCE(folder->written, false);
	return 0;
}

int folder_let_go(struct inode *inode, bool wait)
{
	return let_go(inode, wait ? WAIT_KILLABLE : WAIT_NOT);
}

void folder_let_go_at_end(struct inode *inode)
{
	let_go(inode, WAIT_ALWAYS);
}

/*
 * Page `pgoff` of the file is to be shown, to be written if `write`, and the piece it is in is
 * not: it was shown when the file was shorter, or only to be read. It is shown anew.
 */
static int piece_renew(struct inode *inode, pgoff_t pgoff, bool write)
{
	struct folder_inode *folder = folder_inode(inode);
	struct address_space *mapping = inode->i_mapping;
	pgoff_t number = pgoff / PIECE_PAGES;
	int error = 0;
	void *entry;

	filemap_invalidate_lock(mapping);
	entry = xa_load(&folder->pieces, number);
	if (entry) {
		unsigned long piece = xa_to_value(entry);

		if (pgoff % PIECE_PAGES >= piece_pages(piece) ||
		    (write && !(piece & PIECE_WRITE))) {
			unmap_mapping_pages(mapping, number * PIECE_PAGES, PIECE_PAGES, false);
			error = piece_hide(folder, number, piece, WAIT_KILLABLE);
		}
	}
	filemap_invalidate_unlock(mapping);
	return error;
}

/* Whether the file has page `pgoff`. The host is asked when it had not: it may have grown. */
static bool has_page(struct file *file, pgoff_t pgoff)
{
	struct inode *inode = file_inode(file);

	return pgoff < DIV_ROUND_UP(i_size_read(inode), PAGE_SIZE) ||
	       (!folder_refresh(file) && pgoff < DIV_ROUND_UP(i_size_read(inode), PAGE_SIZE));
}

/* A page of its own for a process that writes what nobody else is to see. */
static vm_fault_t give_copy(struct vm_fault *vmf, struct page *page)
{
	vm_fault_t fault;

	/* The host reads the page from the disk here, which can fail. */
	if (hosted_try_copy(page_address(vmf->cow_page), page_address(page), PAGE_SIZE))
		return VM_FAULT_SIGBUS;
	__SetPageUptodate(vmf->cow_page);
	fault = finish_fault(vmf);
	return fault ?: VM_FAULT_DONE_COW;
}

/*
 * Puts the pages of `piece` that `vma` has room for in the process's tables and attaches them.
 * A fault costs far more than a page, so all of them come with the one that was touched.
 */
static vm_fault_t give_pages(struct vm_fault *vmf, unsigned long piece)
{
	struct vm_area_struct *vma = vmf->vma;
	bool write = vmf->flags & FAULT_FLAG_WRITE;
	pgoff_t first = ALIGN_DOWN(vmf->pgoff, PIECE_PAGES);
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
		if (at == vmf->pgoff)
			answer = fault;
	}
	hosted_space_sync(vma->vm_mm, start, start + ((to - from) << PAGE_SHIFT));
	return answer;
}

static vm_fault_t pages_fault(struct vm_fault *vmf)
{
	const vm_flags_t shared = VM_SHARED | VM_MAYWRITE;
	struct vm_area_struct *vma = vmf->vma;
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

		if (!has_page(file, vmf->pgoff))
			return VM_FAULT_SIGBUS;
		filemap_invalidate_lock_shared(mapping);
		piece = piece_get(file, vmf->pgoff / PIECE_PAGES, write, &error);
		if (piece && within < piece_pages(piece) && (!write || (piece & PIECE_WRITE))) {
			vm_fault_t fault;

			if (vmf->cow_page)
				fault = give_copy(vmf, piece_page(piece) + within);
			else
				fault = give_pages(vmf, piece);
			filemap_invalidate_unlock_shared(mapping);
			return fault;
		}
		filemap_invalidate_unlock_shared(mapping);
		if (!piece)
			return error == -ENOMEM ? VM_FAULT_OOM : VM_FAULT_SIGBUS;
		/* The task is to end: it does when it would touch the page again. */
		if (piece_renew(inode, vmf->pgoff, write))
			return VM_FAULT_NOPAGE;
	}
	return VM_FAULT_SIGBUS;
}

/* With the last mapping of the file the host has it back, to do with as it likes. */
static void pages_close(struct vm_area_struct *vma)
{
	struct inode *inode = file_inode(vma->vm_file);
	struct address_space *mapping = inode->i_mapping;

	if (xa_empty(&folder_inode(inode)->pieces))
		return;
	filemap_invalidate_lock(mapping);
	if (!mapping_mapped(mapping))
		folder_let_go(inode, false);
	filemap_invalidate_unlock(mapping);
}

static const struct vm_operations_struct pages_vm_operations = {
	.fault	= pages_fault,
	.close	= pages_close,
};

const struct address_space_operations folder_pages_operations = {
	/* What is written is in the host's cache already, which the host writes to the disk. */
	.dirty_folio	= noop_dirty_folio,
};

int folder_mmap(struct file *file, struct vm_area_struct *vma)
{
	/* A host that cannot show files. */
	if (!chunks_most())
		return -ENODEV;
	vma->vm_ops = &pages_vm_operations;
	return 0;
}

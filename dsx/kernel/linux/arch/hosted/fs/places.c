// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where the host shows pieces of its files: behind the kernel's physical memory.
 *
 * The kernel has the pages there as the pages of a device: with a record each, but never to
 * hand out for anything else.
 */

#include <linux/align.h>
#include <linux/bitmap.h>
#include <linux/memremap.h>
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/mutex.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>

#include <asm/host.h>

#include "places.h"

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
	/* Whoever reads the records of its pages (hosted_places_mapped): they stay meanwhile. */
	unsigned int readers;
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

bool places_exist(void)
{
	return chunks_most();
}

unsigned long place_at(unsigned long place)
{
	return chunks_at() + (place << PIECE_SHIFT);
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

long place_take(void)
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
		if (chunk->count || chunk->readers)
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

void place_give(unsigned long place)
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

/*
 * The pages that some program has in its memory, each once. The records of a chunk are read with
 * no lock held, since whoever maps a file waits for a place under it: the chunk is only kept.
 */
unsigned long hosted_places_mapped(void)
{
	unsigned long index = 0, mapped = 0, place, at;
	struct chunk *chunk;

	for (;; index++) {
		mutex_lock(&chunks_lock);
		chunk = xa_find(&chunks, &index, ULONG_MAX, XA_PRESENT);
		/* In an empty one nothing is mapped, and its records may be going. */
		if (chunk && chunk->count)
			chunk->readers++;
		else if (chunk)
			chunk = ERR_PTR(-ENOENT);
		mutex_unlock(&chunks_lock);
		if (!chunk)
			return mapped;
		if (IS_ERR(chunk))
			continue;
		for_each_set_bit(place, chunk->used, CHUNK_PIECES) {
			struct page *first = pfn_to_page(PHYS_PFN(chunk->pages.range.start +
								  (place << PIECE_SHIFT)));

			for (at = 0; at < PIECE_PAGES; at++)
				mapped += folio_mapped(page_folio(first + at));
			cond_resched();
		}
		mutex_lock(&chunks_lock);
		if (!--chunk->readers && !chunk->count)
			schedule_work(&shrink);
		mutex_unlock(&chunks_lock);
	}
}

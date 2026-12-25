/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The pages whose bytes are in the memory of a program's own process.
 *
 * The host puts a page that one program alone uses into the memory of that program's process, so the
 * host computer counts it as the program's and has it back as soon as it is free. The kernel hands
 * out, maps and frees such a page as any other. The bytes stay where they are when they can: a new
 * page is zeros that nobody writes, a copy that a program gets as it writes to a page is made in its
 * process, and the kernel's own copies from and to a program are done there by the host.
 *
 * Where the kernel touches the bytes itself it has them brought into its memory first, and they stay
 * there until the page is free. The ways it reaches a page by are few: phystokv(), the functions that
 * copy physical memory, and a mapping of its own (pmap_enter_options()). Each asks here.
 *
 * The host says of each page where it is, in entries that are there by the part. An entry is read by
 * whoever has its page, or with the lock of the pieces held (hosted_pages.c). A part goes only when all
 * of its pages are free, and with that lock, so nobody is at an entry that goes.
 */
#include <mach/mach_types.h>
#include <mach/vm_param.h>
#include <kern/debug.h>
#include <kern/misc_protos.h>
#include <kern/thread.h>
#include <vm/pmap.h>
#include <vm/vm_page_internal.h>
#include <i386/machine_routines.h>
#include <i386/misc_protos.h>
#include <i386/pmap_internal.h>
#include <string.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_owners.h>
#include <hosted/hosted_pages.h>
#include <hosted/hosted_pmap.h>

/* What the host keeps of a page. Both words are written by it and by the kernel, each as a whole. */
struct hosted_owner {
	unsigned long space;
	unsigned long guest;
};

static struct {
	uint64_t zeros;
	uint64_t copies;
	uint64_t homes;
	uint64_t moves;
	uint64_t brought;
	uint64_t reached;
	uint64_t dropped;
} counts;

/* The byte of the kernel's memory at `pa`, as the host counts. Too large for what is no memory. */
static unsigned long
memory_at(pmap_paddr_t pa)
{
	return physmap_base + pa - hosted_table->memory_base;
}

static unsigned char
part_says(unsigned long at)
{
	return __atomic_load_n(&hosted_table->page_owners_there[at >> hosted_table->page_owners_shift],
	           __ATOMIC_ACQUIRE);
}

/* The entry of a page, or NULL when there is none, and then the page is in the kernel's memory. */
static struct hosted_owner *
owner_of(unsigned long at)
{
	if (hosted_table->page_owners == NULL || at >= hosted_table->memory_size || part_says(at) != 1) {
		return NULL;
	}
	return &hosted_table->page_owners[at >> PAGE_SHIFT];
}

/* The same, and the entry comes when there is none. NULL when the host has no memory for it. */
static struct hosted_owner *
owner_made(unsigned long at)
{
	struct hosted_owner *owner = owner_of(at);

	if (owner == NULL && hosted_table->page_owners != NULL && at < hosted_table->memory_size &&
	    hosted_table->page_owners_ready(at) != 0) {
		owner = owner_of(at);
	}
	return owner;
}

static unsigned long
space_of(unsigned long at)
{
	const struct hosted_owner *owner = owner_of(at);

	return owner == NULL ? 0 : __atomic_load_n(&owner->space, __ATOMIC_ACQUIRE);
}

bool
hosted_page_elsewhere(pmap_paddr_t pa)
{
	return space_of(memory_at(pa)) != 0;
}

bool
hosted_page_away(pmap_paddr_t pa)
{
	const unsigned long space = space_of(memory_at(pa));

	return space != 0 && space != HOSTED_PAGE_LOST;
}

bool
hosted_page_bring(pmap_paddr_t pa)
{
	const unsigned long at = memory_at(pa) & ~(unsigned long)PAGE_MASK;
	unsigned long space;

	while ((space = space_of(at)) != 0) {
		if (space == HOSTED_PAGE_LOST) {
			panic("the page at %#llx was in a process that is gone", pa);
		}
		/* The page's piece may have none of the host's memory, and may go again before the page comes. */
		if (!hosted_memory_take(trunc_page_64(pa), PAGE_SIZE)) {
			return false;
		}
		hosted_table->page_bring(at, 0);
		os_atomic_inc(&counts.brought, relaxed);
	}
	return true;
}

void
hosted_page_here(pmap_paddr_t pa)
{
	for (;;) {
		uint32_t rooms = hosted_pages_rooms();

		if (hosted_page_bring(pa)) {
			return;
		}
		hosted_pages_wait(rooms);
	}
}

/* Has memory be behind a page that is the kernel's to write to. */
static void
page_memory(pmap_paddr_t pa)
{
	for (;;) {
		uint32_t rooms = hosted_pages_rooms();

		if (hosted_memory_take(pa, PAGE_SIZE)) {
			return;
		}
		hosted_pages_wait(rooms);
	}
}

vm_offset_t
hosted_page_address(pmap_paddr_t pa)
{
	if (hosted_page_elsewhere(pa)) {
		hosted_page_here(pa);
	}
	return (vm_offset_t)PHYSMAP_PTOV(pa);
}

void
hosted_page_taken(ppnum_t page)
{
	const unsigned long nothing = HOSTED_PAGE_EMPTY | HOSTED_PAGE_UNWRITTEN;
	struct hosted_owner *owner = owner_of(memory_at(ptoa((pmap_paddr_t)page)));

	/* Most say neither, and nothing is written then. */
	if (owner != NULL && (__atomic_load_n(&owner->guest, __ATOMIC_RELAXED) & nothing) != 0) {
		__atomic_fetch_and(&owner->guest, ~nothing, __ATOMIC_RELAXED);
	}
}

void
hosted_page_new(ppnum_t page)
{
	const pmap_paddr_t pa = ptoa((pmap_paddr_t)page);
	struct hosted_owner *owner = owner_made(memory_at(pa));

	if (owner == NULL) {
		page_memory(pa);
		bzero_phys(pa, PAGE_SIZE);
		return;
	}
	if (__atomic_load_n(&owner->space, __ATOMIC_ACQUIRE) != 0) {
		/* What a process has of it is no more. */
		hosted_table->page_drop(memory_at(pa), 1);
	}
	__atomic_store_n(&owner->space, HOSTED_PAGE_NEW, __ATOMIC_RELEASE);
	os_atomic_inc(&counts.zeros, relaxed);
	vm_page_piece_look(page);
}

bool
hosted_page_copied(ppnum_t to, ppnum_t from, unsigned long space)
{
	const unsigned long at = memory_at(ptoa((pmap_paddr_t)to));

	if (space != 0 && owner_made(at) != NULL &&
	    hosted_table->page_copy_for(at, memory_at(ptoa((pmap_paddr_t)from)), space) != 0) {
		os_atomic_inc(&counts.copies, relaxed);
		vm_page_piece_look(to);
		return true;
	}
	/* The kernel writes to it after this. */
	hosted_page_taken(to);
	page_memory(ptoa((pmap_paddr_t)to));
	return false;
}

void
hosted_page_home(ppnum_t page, unsigned long space)
{
	const unsigned long at = memory_at(ptoa((pmap_paddr_t)page));

	/* A copy of a page into itself is the page put where it is wanted. */
	if (owner_made(at) != NULL && space_of(at) == 0 && hosted_table->page_copy_for(at, at, space) != 0) {
		os_atomic_inc(&counts.homes, relaxed);
		vm_page_piece_look(page);
	}
}

bool
hosted_page_moved(ppnum_t to, ppnum_t from)
{
	const pmap_paddr_t to_pa = ptoa((pmap_paddr_t)to), from_pa = ptoa((pmap_paddr_t)from);
	const unsigned long space = space_of(memory_at(from_pa));

	if (space == HOSTED_PAGE_NEW) {
		hosted_page_new(to);
		return true;
	}
	if (space != 0 && space != HOSTED_PAGE_LOST && owner_made(memory_at(to_pa)) != NULL &&
	    hosted_table->page_copy(memory_at(to_pa), memory_at(from_pa), 0) != 0) {
		os_atomic_inc(&counts.moves, relaxed);
		vm_page_piece_look(to);
		return true;
	}
	if (space != 0 && hosted_page_reach(from_pa, PHYSMAP_PTOV(to_pa), PAGE_SIZE, false)) {
		return true;
	}
	if (space != 0 && !hosted_page_bring(from_pa)) {
		return false;
	}
	bcopy_phys(from_pa, to_pa, PAGE_SIZE);
	return true;
}

bool
hosted_page_reach(pmap_paddr_t pa, void *bytes, vm_size_t length, bool write)
{
	const unsigned long space = space_of(memory_at(pa));

	if (space == HOSTED_PAGE_NEW && !write) {
		/* It may be the program's meanwhile, which has yet to write to it: zeros are what it held. */
		bzero(bytes, length);
		return true;
	}
	if (space == 0 || space == HOSTED_PAGE_NEW || space == HOSTED_PAGE_LOST ||
	    hosted_table->page_reach(memory_at(pa), bytes, length, write) != length) {
		return false;
	}
	os_atomic_inc(&counts.reached, relaxed);
	return true;
}

void
hosted_copy_physical(pmap_paddr_t from, pmap_paddr_t to, vm_size_t length)
{
	void *there = (void *)hosted_page_address(to);

	hosted_memory_ready(to, length);
	if (!hosted_page_elsewhere(from) || !hosted_page_reach(from, there, length, false)) {
		bcopy((const void *)hosted_page_address(from), there, length);
	}
}

void *
hosted_page_read(ppnum_t page, void *room)
{
	const pmap_paddr_t pa = ptoa((pmap_paddr_t)page);

	if (hosted_page_elsewhere(pa) && hosted_page_reach(pa, room, PAGE_SIZE, false)) {
		return room;
	}
	return (void *)hosted_page_address(pa);
}

void
hosted_pages_freed(struct hosted_freed *freed)
{
	if (freed->count != 0) {
		hosted_table->page_drop(memory_at(ptoa((pmap_paddr_t)freed->first)), freed->count);
		os_atomic_add(&counts.dropped, freed->count, relaxed);
		hosted_room_made();
		freed->count = 0;
	}
}

void
hosted_page_freed(struct hosted_freed *freed, ppnum_t page)
{
	const unsigned long at = memory_at(ptoa((pmap_paddr_t)page));
	const struct hosted_owner *owner;

	if (hosted_table->page_owners == NULL || at >= hosted_table->memory_size) {
		return;
	}
	owner = owner_of(at);
	/* A page that a driver of the host's may hold still is not used again before the host saw to it. */
	if (owner == NULL ? part_says(at) != HOSTED_OWNERS_HELD :
	    __atomic_load_n(&owner->space, __ATOMIC_ACQUIRE) == 0 &&
	    (__atomic_load_n(&owner->guest, __ATOMIC_ACQUIRE) & HOSTED_PAGE_HELD) == 0) {
		return;
	}
	if (freed->count != 0 && page == freed->first + freed->count) {
		freed->count++;
	} else if (freed->count != 0 && page + 1 == freed->first) {
		freed->first = page;
		freed->count++;
	} else {
		hosted_pages_freed(freed);
		*freed = (struct hosted_freed){ .first = page, .count = 1 };
	}
}

bool
hosted_owners_part(ppnum_t page, ppnum_t *first, ppnum_t *last)
{
	const unsigned long at = memory_at(ptoa((pmap_paddr_t)page));
	unsigned long part;

	if (owner_of(at) == NULL) {
		return false;
	}
	part = at >> hosted_table->page_owners_shift << hosted_table->page_owners_shift;
	*first = page - (ppnum_t)atop(at - part);
	*last = *first + (ppnum_t)atop(1ul << hosted_table->page_owners_shift) - 1;
	return true;
}

void
hosted_owners_leave(ppnum_t first, ppnum_t last)
{
	const unsigned long at = memory_at(ptoa((pmap_paddr_t)first));
	const unsigned long length = ptoa((unsigned long)(last - first) + 1);

	if (hosted_table->page_owners_leave(at, length) != 0) {
		hosted_table->page_owners_free(at, length);
	}
}

void
hosted_owners_report(void)
{
	unsigned long parts = 0, there = 0;

	if (hosted_table->page_owners == NULL) {
		printf("dsx: this host has every program's pages in the kernel's memory\n");
		return;
	}
	for (unsigned long at = 0; at < hosted_table->memory_size;
	    at += 1ul << hosted_table->page_owners_shift) {
		parts++;
		there += part_says(at) == 1;
	}
	printf("dsx: programs' own pages: %llu began as zeros nobody wrote, %llu were copied in a process, "
	    "%llu went to one, %llu moved in one, %llu came to the kernel, %llu reads and writes were done "
	    "there, %llu came free\n", counts.zeros, counts.copies, counts.homes, counts.moves,
	    counts.brought, counts.reached, counts.dropped);
	printf("dsx: %lu of %lu parts of the entries of who has a page are there\n", there, parts);
}

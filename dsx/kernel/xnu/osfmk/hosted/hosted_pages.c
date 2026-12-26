/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Free physical memory that the host has back, and the records of it that hold no memory.
 *
 * The kernel's physical memory is a range of addresses, and the host has memory behind those that
 * are used. The kernel's allocator counts all of it as free from the start, and each 64 KiB of it,
 * a piece, is one of these:
 *
 * - There: some of its pages are in use, or all of them are on the free queue. The memory is there,
 *   and so is what the kernel keeps of each of its pages.
 * - Away: all of its pages are free, none is on the free queue, and the host has the memory. A piece
 *   nobody ever used is no different from one that went back.
 *
 * - Closed: some of its pages are in use, and their bytes are in programs' own processes. What the kernel
 *   keeps of the pages is there, and the host has the memory. Its free pages are for programs alone, whose
 *   first piece comes like this.
 *
 * A piece comes when the free queue has no page left, and goes when all of its pages are free and
 * a processor has nothing better to do: a thread of the lowest priority gives it back
 * (vm_page_give_back()), and the last page of a piece that comes free wakes it. Nothing looks for
 * either on a timer. The free queue gives pages of broken pieces first, and the lowest piece that is away
 * comes first, so what is in use stays together.
 *
 * The kernel keeps three things of every page: its record (struct vm_page), the head of the list of
 * its mappings, and a byte of attributes, 81 bytes. For a page in a piece that is away none of
 * them says anything, and nobody reads them: whoever walks the records asks hosted_page_there()
 * first, and everybody else has the page. So they are arrays of addresses too. Their memory comes with
 * the piece, and goes when the last piece it has anything of is away. What the host gives is
 * zeros, which is no mapping and no attribute, and the record is written as the piece comes.
 *
 * The host may have no memory for a piece. Then none that is away counts as free, so the kernel is
 * short of pages and does what it does then: it frees some of its own, and who needs one waits. They
 * count again when the host says that a guest's process is gone, or takes a piece back.
 */
#include <mach/mach_types.h>
#include <mach/vm_param.h>
#include <kern/debug.h>
#include <kern/locks.h>
#include <kern/sched.h>
#include <kern/sched_prim.h>
#include <kern/thread.h>
#include <kern/thread_call.h>
#include <vm/pmap.h>
#include <vm/vm_page_internal.h>
#include <i386/machine_routines.h>
#include <i386/pmap_internal.h>
#include <string.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_owners.h>
#include <hosted/hosted_pages.h>
#include <hosted/hosted_pmap.h>

#define PIECE           (HOSTED_PIECE_PAGES * PAGE_SIZE)

_Static_assert(PIECE == 64 * 1024, "the host makes memory ready in pieces of 64 KiB");

static LCK_GRP_DECLARE(hosted_pages_group, "hosted pages");
static LCK_MTX_DECLARE(hosted_pages_mutex, &hosted_pages_group);

void *hosted_page_heads;
char *hosted_page_attributes;
ppnum_t hosted_first_page;
ppnum_t hosted_last_page;

/* What the kernel keeps of each page from `first` on. */
struct table {
	vm_offset_t start;
	vm_size_t size;         /* of the whole array */
	vm_size_t each;
	ppnum_t first;
};

enum { HEADS, ATTRIBUTES, RECORDS, TABLES };
static struct table tables[TABLES];

/* A bit for each piece. `away` is written with both locks, `whole` with the free queue's. */
static uint64_t *away;
static uint64_t *whole;
/* The pieces that are for programs' pages, written with both locks, and those the giver is to close. */
static uint64_t *closed;
static uint64_t *closing;
static uint32_t to_close;
static uint32_t closing_from;
static uint32_t pieces;
/* No piece before this one is away, or is whole. */
static uint32_t away_from;
static uint32_t whole_from;
static struct hosted_pages_counts counts;
/* The thread that gives pieces back waits for one. With the free queue's lock. */
static bool giver_waits;
/* The host had no memory for the last piece that was asked for. With both locks. */
static bool refused;
/* How often the host said that it may have some again, and what then counts the pieces again. */
static uint32_t rooms_came;
static thread_call_data_t room_call;
static bool room_call_there;
/* A test has pieces refused. */
static bool test_refuses;

static uint32_t
piece_of(ppnum_t page)
{
	return (page - hosted_first_page) / HOSTED_PIECE_PAGES;
}

static ppnum_t
first_of(uint32_t piece)
{
	return hosted_first_page + piece * HOSTED_PIECE_PAGES;
}

static bool
has(const uint64_t *bits, uint32_t piece)
{
	return __atomic_load_n(&bits[piece / 64], __ATOMIC_RELAXED) >> (piece % 64) & 1;
}

static void
put(uint64_t *bits, uint32_t piece, bool value)
{
	uint64_t bit = 1ull << (piece % 64);
	uint64_t word = bits[piece / 64];

	__atomic_store_n(&bits[piece / 64], value ? word | bit : word & ~bit, __ATOMIC_RELAXED);
}

/* The first piece from `piece` on whose bit is `value`, or `pieces`. */
static uint32_t
next(const uint64_t *bits, uint32_t piece, bool value)
{
	while (piece < pieces) {
		uint64_t word = __atomic_load_n(&bits[piece / 64], __ATOMIC_RELAXED);

		word = (value ? word : ~word) >> (piece % 64);
		if (word != 0) {
			return MIN(piece + (uint32_t)__builtin_ctzll(word), pieces);
		}
		piece = (piece | 63) + 1;
	}
	return pieces;
}

static pmap_paddr_t
physical(vm_offset_t address)
{
	return address - physmap_base;
}

static bool
host_takes(vm_offset_t address, vm_size_t length)
{
	return hosted_table->memory_free(address - hosted_table->memory_base, length) != 0;
}

void
hosted_pages_tables(void)
{
	vm_size_t pages = atop(hosted_table->memory_size);
	unsigned long words = (pages / HOSTED_PIECE_PAGES + 1 + 63) / 64;

	hosted_first_page = (ppnum_t)atop(physical(hosted_table->memory_base));
	hosted_last_page = hosted_first_page + (ppnum_t)pages - 1;
	if (hosted_first_page % HOSTED_PIECE_PAGES != 0) {
		panic("the memory begins at %#lx, inside a piece", hosted_table->memory_base);
	}
	pieces = (uint32_t)((pages + HOSTED_PIECE_PAGES - 1) / HOSTED_PIECE_PAGES);

	/* What pmap_steal_memory() gives is zeros: nobody had it before. */
	away = pmap_steal_memory(words * sizeof(*away), sizeof(*away));
	whole = pmap_steal_memory(words * sizeof(*whole), sizeof(*whole));
	closed = pmap_steal_memory(words * sizeof(*closed), sizeof(*closed));
	closing = pmap_steal_memory(words * sizeof(*closing), sizeof(*closing));

	tables[HEADS].each = sizeof(struct pv_rooted_entry);
	tables[ATTRIBUTES].each = sizeof(*hosted_page_attributes);
	for (int i = HEADS; i <= ATTRIBUTES; i++) {
		tables[i].first = hosted_first_page;
		tables[i].size = pages * tables[i].each;
		tables[i].start = (vm_offset_t)pmap_steal_freeable_memory(tables[i].size);
	}
	hosted_page_heads = (void *)(tables[HEADS].start - hosted_first_page * tables[HEADS].each);
	hosted_page_attributes = (char *)(tables[ATTRIBUTES].start - hosted_first_page);
}

/* Has what the kernel keeps of the `count` pages from `page` on be there, or returns false. */
static bool
tables_ready(ppnum_t page, uint32_t count)
{
	for (int i = 0; i < TABLES; i++) {
		const struct table *table = &tables[i];
		vm_offset_t from, to;

		if (page + count <= table->first) {
			/* Pages the kernel took at its start have no record. */
			continue;
		}
		from = page <= table->first ? 0 : (page - table->first) * table->each;
		to = MIN((page + count - table->first) * table->each, table->size);
		if (from < to && !hosted_memory_take(physical(table->start + from), to - from)) {
			return false;
		}
	}
	return true;
}

/* Gives back what the kernel keeps of a piece that went, where that is of no piece that is there. */
static void
tables_trim(ppnum_t page)
{
	for (int i = 0; i < TABLES; i++) {
		const struct table *table = &tables[i];
		vm_offset_t end = table->start + table->size;
		vm_offset_t at = table->start + (page - table->first) * table->each;
		vm_offset_t to = at + HOSTED_PIECE_PAGES * table->each;

		for (at &= ~(vm_offset_t)(PIECE - 1); at < to; at += PIECE) {
			ppnum_t low, high;

			/* The array's neighbours have the rest of its first and last piece. */
			if (at < table->start || at + PIECE > end) {
				continue;
			}
			low = table->first + (ppnum_t)((at - table->start) / table->each);
			high = table->first + (ppnum_t)((at + PIECE - 1 - table->start) / table->each);
			if (next(away, piece_of(low), false) > piece_of(high) && host_takes(at, PIECE)) {
				counts.records_gone++;
			}
		}
	}
}

/* Lets go of the entries of who has a page, where they speak of nothing but pieces that are away. */
static void
owners_trim(ppnum_t page)
{
	ppnum_t first, last;

	if (hosted_owners_part(page, &first, &last) && first >= hosted_first_page &&
	    last <= hosted_last_page && next(away, piece_of(first), false) > piece_of(last)) {
		hosted_owners_leave(first, last);
	}
}

uint32_t
hosted_pages_start(void *records, vm_size_t size, vm_size_t room, ppnum_t first, uint32_t count)
{
	ppnum_t from = first + (HOSTED_PIECE_PAGES - first % HOSTED_PIECE_PAGES) % HOSTED_PIECE_PAGES;
	ppnum_t end = first + count;
	uint32_t piece;

	tables[RECORDS] = (struct table){
		.start = (vm_offset_t)records, .size = room, .each = size, .first = first,
	};
	end -= end % HOSTED_PIECE_PAGES;
	if (from < end) {
		for (piece = piece_of(from); piece < piece_of(end); piece++) {
			put(away, piece, true);
			counts.away++;
		}
	}
	for (piece = 0; piece < pieces; piece++) {
		if (!has(away, piece) && !tables_ready(first_of(piece),
		    MIN(HOSTED_PIECE_PAGES, hosted_last_page + 1 - first_of(piece)))) {
			panic("the host has no memory for the kernel to start with");
		}
	}
	return counts.away * HOSTED_PIECE_PAGES;
}

bool
hosted_page_there(ppnum_t page)
{
	return !has(away, piece_of(page));
}

ppnum_t
hosted_page_next_there(ppnum_t page)
{
	uint32_t piece = piece_of(page);
	uint32_t there = next(away, piece, false);

	if (there == piece) {
		return page;
	}
	return there == pieces ? hosted_last_page + 1 : first_of(there);
}

void
hosted_pages_lock(void)
{
	lck_mtx_lock(&hosted_pages_mutex);
}

void
hosted_pages_unlock(void)
{
	lck_mtx_unlock(&hosted_pages_mutex);
}

static void
wake_giver(void)
{
	if (giver_waits) {
		giver_waits = false;
		thread_wakeup(&giver_waits);
	}
}

void
hosted_piece_whole(ppnum_t page)
{
	uint32_t piece = piece_of(page);

	put(whole, piece, true);
	whole_from = MIN(whole_from, piece);
	counts.whole++;
	wake_giver();
}

bool
hosted_pieces_can_close(void)
{
	return hosted_table->memory_ready != NULL && hosted_table->page_owners != NULL;
}

bool
hosted_piece_closed(ppnum_t page)
{
	return has(closed, piece_of(page));
}

bool
hosted_piece_ready(ppnum_t page)
{
	const unsigned long *ready = hosted_table->memory_ready;
	uint32_t piece = piece_of(page);

	return ready == NULL || __atomic_load_n(&ready[piece / 64], __ATOMIC_ACQUIRE) >> (piece % 64) & 1;
}

bool
hosted_piece_memory(ppnum_t first)
{
	return !test_refuses && hosted_memory_take(ptoa((pmap_paddr_t)first), PIECE);
}

void
hosted_piece_closes(ppnum_t first)
{
	uint32_t piece = piece_of(first);

	if (!has(closing, piece)) {
		put(closing, piece, true);
		closing_from = MIN(closing_from, piece);
		to_close++;
		wake_giver();
	}
}

static void
close_no_more(uint32_t piece)
{
	if (has(closing, piece)) {
		put(closing, piece, false);
		to_close--;
	}
}

bool
hosted_piece_to_close(ppnum_t *first)
{
	closing_from = next(closing, closing_from, true);
	if (closing_from == pieces) {
		return false;
	}
	close_no_more(closing_from);
	*first = first_of(closing_from);
	return true;
}

static void
set_closed(uint32_t piece, bool value)
{
	if (has(closed, piece) != value) {
		put(closed, piece, value);
		if (value) {
			counts.closed++;
		} else {
			counts.closed--;
		}
	}
}

void
hosted_piece_closed_now(ppnum_t first)
{
	set_closed(piece_of(first), true);
}

void
hosted_piece_opened(ppnum_t first)
{
	set_closed(piece_of(first), false);
	counts.opened++;
}

void
hosted_pieces_close(struct hosted_piece_asked *asked, uint32_t count)
{
	/* With the lock of the pieces. */
	static unsigned long pairs[32][2];

	for (uint32_t from = 0, some; from < count; from += some) {
		some = MIN(count - from, (uint32_t)(sizeof(pairs) / sizeof(pairs[0])));
		for (uint32_t at = 0; at < some; at++) {
			pairs[at][0] = physmap_base + ptoa((pmap_paddr_t)asked[from + at].first) -
			    hosted_table->memory_base;
			pairs[at][1] = asked[from + at].elsewhere;
		}
		if (hosted_table->pieces_away(&pairs[0][0], some) != 0) {
			hosted_room_made();
		}
		for (uint32_t at = 0; at < some; at++) {
			asked[from + at].went = pairs[at][1] == 0;
			counts.emptied += pairs[at][1] == 0;
		}
	}
}

/* What the thread runs each time it is woken. */
static void
give(__unused void *parameter, __unused wait_result_t result)
{
	bool taken = vm_page_give_back();

	vm_page_close_pieces();
	vm_free_page_lock();
	/* What the host did not take now is tried again with the next piece. */
	if (to_close == 0 && (!taken || counts.whole == 0)) {
		giver_waits = true;
		assert_wait(&giver_waits, THREAD_UNINT);
	}
	vm_free_page_unlock();
	thread_block(give);
	/*NOTREACHED*/
}

static void
count_again(__unused thread_call_param_t parameter, __unused thread_call_param_t other)
{
	vm_page_room_came();
}

void
hosted_pages_giver_start(void)
{
	thread_t thread;

	thread_call_setup(&room_call, count_again, NULL);
	__atomic_store_n(&room_call_there, true, __ATOMIC_RELEASE);
	if (kernel_thread_start_priority(give, NULL, DEPRESSPRI, &thread) != KERN_SUCCESS) {
		panic("no thread to give memory back with");
	}
	thread_set_thread_name(thread, "hosted_pages");
	thread_deallocate(thread);
}

void
hosted_piece_broken(ppnum_t page)
{
	uint32_t piece = piece_of(page);

	if (has(whole, piece)) {
		put(whole, piece, false);
		counts.whole--;
	}
}

bool
hosted_piece_to_give(ppnum_t *first)
{
	whole_from = next(whole, whole_from, true);
	if (whole_from == pieces) {
		return false;
	}
	*first = first_of(whole_from);
	return true;
}

void
hosted_piece_leaves(ppnum_t first)
{
	uint32_t piece = piece_of(first);

	put(away, piece, true);
	away_from = MIN(away_from, piece);
	counts.away++;
	set_closed(piece, false);
	close_no_more(piece);
}

bool
hosted_piece_give(ppnum_t first, bool *room)
{
	uint64_t records = counts.records_gone;

	/* A closed piece may have nothing but its records. */
	*room = hosted_piece_ready(first);
	if (*room && !host_takes(physmap_base + ptoa((pmap_paddr_t)first), PIECE)) {
		return false;
	}
	counts.gone++;
	tables_trim(first);
	owners_trim(first);
	*room = *room || counts.records_gone != records;
	if (*room) {
		/* The host has memory for one piece more. */
		__atomic_fetch_add(&rooms_came, 1, __ATOMIC_ACQ_REL);
	}
	return true;
}

bool
hosted_piece_to_bring(ppnum_t *first)
{
	if (refused) {
		return false;
	}
	away_from = next(away, away_from, true);
	if (away_from == pieces) {
		return false;
	}
	*first = first_of(away_from);
	return true;
}

bool
hosted_piece_bring(ppnum_t first, bool memory)
{
	if (test_refuses || (memory && !hosted_piece_memory(first))) {
		return false;
	}
	if (!tables_ready(first, HOSTED_PIECE_PAGES)) {
		/* What came of it goes back. */
		(void)host_takes(physmap_base + ptoa((pmap_paddr_t)first), PIECE);
		tables_trim(first);
		return false;
	}
	counts.brought++;
	return true;
}

uint32_t
hosted_pages_rooms(void)
{
	return __atomic_load_n(&rooms_came, __ATOMIC_ACQUIRE);
}

uint32_t
hosted_pages_refused(uint32_t rooms)
{
	/* First the word, then the look: who makes room does it the other way round. */
	__atomic_store_n(&refused, true, __ATOMIC_SEQ_CST);
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
	if (rooms != hosted_pages_rooms()) {
		refused = false;
		return 0;
	}
	counts.refused++;
	return counts.away * HOSTED_PIECE_PAGES;
}

uint32_t
hosted_pages_counted_again(void)
{
	if (!refused) {
		return 0;
	}
	refused = false;
	return counts.away * HOSTED_PIECE_PAGES;
}

bool
hosted_pages_are_refused(void)
{
	return refused;
}

void
hosted_pages_wait(uint32_t rooms)
{
	if (get_preemption_level() != 0 || !ml_get_interrupts_enabled()) {
		panic("the host has no memory for a page that is used with a lock held");
	}
	vm_page_host_refused(rooms);
	assert_wait(&rooms_came, THREAD_UNINT);
	if (rooms != hosted_pages_rooms()) {
		clear_wait(current_thread(), THREAD_AWAKENED);
	}
	thread_block(THREAD_CONTINUE_NULL);
}

void
hosted_pages_wake(void)
{
	thread_wakeup(&rooms_came);
}

void
hosted_room_came(void)
{
	/* The count first: who was refused just now looks at it before the call can take the lock. */
	__atomic_fetch_add(&rooms_came, 1, __ATOMIC_ACQ_REL);
	if (__atomic_load_n(&room_call_there, __ATOMIC_ACQUIRE)) {
		thread_call_enter(&room_call);
	}
}

void
hosted_room_made(void)
{
	__atomic_fetch_add(&rooms_came, 1, __ATOMIC_SEQ_CST);
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
	if (__atomic_load_n(&refused, __ATOMIC_SEQ_CST)) {
		hosted_room_came();
	}
}

void
hosted_pages_refuse(bool refuse)
{
	hosted_pages_lock();
	test_refuses = refuse;
	hosted_pages_unlock();
}

void
hosted_piece_came(ppnum_t first, bool for_programs)
{
	put(away, piece_of(first), false);
	counts.away--;
	set_closed(piece_of(first), for_programs);
}

/* All pages of the piece are free, and the memory is there or the host may have it. */
static bool
can_be_had(uint32_t piece)
{
	return (has(whole, piece) && !has(closed, piece)) || (!refused && has(away, piece));
}

ppnum_t
hosted_pieces_run(uint32_t count, ppnum_t last, ppnum_t mask)
{
	uint32_t piece = 0;

	while (piece < pieces) {
		ppnum_t from, end;

		if (!can_be_had(piece)) {
			piece++;
			continue;
		}
		from = first_of(piece);
		while (piece < pieces && can_be_had(piece)) {
			piece++;
		}
		end = first_of(piece);
		from = (from + mask) & ~mask;
		if (last != 0 && end > last) {
			end = last + 1;
		}
		if (from < end && end - from >= count) {
			return from;
		}
	}
	return 0;
}

uint32_t
hosted_memory_retire(vm_offset_t address, vm_size_t length)
{
	vm_offset_t from = round_page(address);
	vm_offset_t to = trunc_page(address + length);
	vm_offset_t base = hosted_table->memory_base;

	/* The window shows memory that the kernel frees by its pages. */
	if (from >= to || from < base || to > base + hosted_table->memory_size) {
		return 0;
	}
	return host_takes(from, to - from) ? (uint32_t)atop(to - from) : 0;
}

void
hosted_pages_count(struct hosted_pages_counts *to)
{
	*to = counts;
}

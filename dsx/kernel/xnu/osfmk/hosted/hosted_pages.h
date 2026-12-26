/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Free physical memory that the host has back, and the records of it that hold no memory.
 *
 * What the kernel's page allocator (vm/vm_resident.c) asks of the machine layer. A piece is 64 KiB
 * of physical memory, HOSTED_PIECE_PAGES pages, and one clump of the allocator's free queue.
 */
#ifndef _HOSTED_HOSTED_PAGES_H_
#define _HOSTED_HOSTED_PAGES_H_

#include <stdbool.h>
#include <stdint.h>
#include <mach/vm_types.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

#define HOSTED_PIECE_PAGES      16u

/* What the kernel has of the memory, for the report. */
struct hosted_pages_counts {
	uint32_t away;                  /* pieces that are free and whose memory the host has */
	uint32_t whole;                 /* pieces that are free as a whole and wait to go */
	uint64_t brought;               /* pieces taken into use, ever */
	uint64_t gone;                  /* pieces the host got back, ever */
	uint64_t records_gone;          /* pieces of records the host got back, ever */
	uint64_t refused;               /* how often the host had no memory for a piece */
	uint32_t closed;                /* pieces that are for programs' pages, without memory as a rule */
	uint64_t emptied;               /* pieces closed because nothing was in them any more, ever */
	uint64_t opened;                /* closed pieces that are for anybody again, ever */
};

/*
 * Takes addresses for what the kernel keeps of each page, and says where the physical map's are.
 * Called once, before vm_pages[] has its addresses, with room for `pages` pages from number 0 on.
 */
extern void hosted_pages_tables(void);
extern void *hosted_page_heads;         /* the entry of page 0, if there were one */
extern char *hosted_page_attributes;    /* the same */
/* The first and the last page there is. */
extern ppnum_t hosted_first_page;
extern ppnum_t hosted_last_page;

/*
 * Says that the `count` pages from `first` on are free, and that the record of the first is at
 * `records`, each of `size` bytes, in an array of `room` bytes. Every whole piece of them is away.
 * Returns how many pages are in those.
 */
extern uint32_t hosted_pages_start(void *records, vm_size_t size, vm_size_t room, ppnum_t first,
    uint32_t count);

/* Whether the page's piece is in use or on the free queue: its memory and its records are there. */
extern bool hosted_page_there(ppnum_t page);
/* The first page from `page` on that is, or one past the last page. */
extern ppnum_t hosted_page_next_there(ppnum_t page);

/*
 * One piece at a time goes or comes, and one thread sees to it. The lock is taken before the
 * free queue's.
 */
extern void hosted_pages_lock(void);
extern void hosted_pages_unlock(void);

/* All the pages of the page's piece are on the free queue now. With the free queue's lock. */
extern void hosted_piece_whole(ppnum_t page);
/* A page of the piece leaves the free queue. With the free queue's lock. */
extern void hosted_piece_broken(ppnum_t page);

/* The first page of a piece that is whole, or false. With both locks. */
extern bool hosted_piece_to_give(ppnum_t *first);
/*
 * Has the host take the memory of a piece none of whose pages is on the free queue or in use, and
 * of the records that only such pieces have. False when the host kept it: the piece is there then.
 * The first is called with both locks, the second with the lock of the pieces alone.
 */
extern void hosted_piece_leaves(ppnum_t first);
extern bool hosted_piece_give(ppnum_t first, bool *room);

/*
 * A piece is closed when no page of it has its bytes in the kernel's memory, though some are in use: they
 * are in programs' processes (hosted_owners.h). The records are there, and the host has the memory. The
 * free pages of a closed piece are given to programs alone. One of its pages may be brought all the same:
 * the piece has memory then, and is closed still.
 *
 * Only where the host sets memory aside before it is used is there anything to gain, which the first says.
 */
extern bool hosted_pieces_can_close(void);
extern bool hosted_piece_closed(ppnum_t page);
/* Whether the piece has memory of the host's set aside. */
extern bool hosted_piece_ready(ppnum_t page);
/* Has it have some. False when the host has none. */
extern bool hosted_piece_memory(ppnum_t first);
/* Nothing is in the piece as far as its records say: the giver is to close it. With the free queue's lock. */
extern void hosted_piece_closes(ppnum_t first);
/* One of those, which is none of them then, or false. With both locks. */
extern bool hosted_piece_to_close(ppnum_t *first);
/* The piece is closed from now on, or no more. With both locks. */
extern void hosted_piece_closed_now(ppnum_t first);
extern void hosted_piece_opened(ppnum_t first);

/* Has the host take the memory of `count` pieces, if nothing is in them. With the lock of the pieces. */
struct hosted_piece_asked {
	ppnum_t first;
	uint32_t elsewhere;     /* a bit for each page that is not the kernel's. The others are free. */
	bool went;              /* the answer */
};
extern void hosted_pieces_close(struct hosted_piece_asked *asked, uint32_t count);

/* The first page of the lowest piece that is away, or false. With the lock of the pieces. */
extern bool hosted_piece_to_bring(ppnum_t *first);
/*
 * Its memory and records are there after this. The records are zeros, or what they were. False when
 * the host has no memory for it: the piece is away as before. Without `memory` only the records come.
 */
extern bool hosted_piece_bring(ppnum_t first, bool memory);
/* Everybody may look at its records. It may be closed from the start. With both locks. */
extern void hosted_piece_came(ppnum_t first, bool closed);

/*
 * When the host has no memory for a piece it has none for the others that are away, and they do not
 * count as free. hosted_pages_rooms() is how often the host said that it may have some again. The
 * second says that it refused after `rooms` was read, and returns how many pages count no more, 0 when
 * the host said so meanwhile. The third returns how many count again, 0 when all did. The last two
 * with both locks, and the look with the lock of the pieces.
 */
extern uint32_t hosted_pages_rooms(void);
extern uint32_t hosted_pages_refused(uint32_t rooms);
extern uint32_t hosted_pages_counted_again(void);
extern bool hosted_pages_are_refused(void);

/*
 * Waits until the host may have memory again, after it had none for a page and hosted_pages_rooms() was
 * `rooms` before that was asked. What is away does not count as free meanwhile. hosted_pages_wake() has
 * those who wait look again.
 */
extern void hosted_pages_wait(uint32_t rooms);
extern void hosted_pages_wake(void);

/* The host said that it may have memory again. In an interrupt. */
extern void hosted_room_came(void);
/* The kernel gave the host some back. */
extern void hosted_room_made(void);

/* Has pieces be refused as if the host had no memory, to see what the kernel does. */
extern void hosted_pages_refuse(bool refuse);

/*
 * The first of `count` free pages that follow each other, in pieces that are free as a whole, there
 * or away, or 0. `mask` are the bits the first page's number does not have, and `last` is the
 * highest page that will do, 0 for any. With both locks.
 */
extern ppnum_t hosted_pieces_run(uint32_t count, ppnum_t last, ppnum_t mask);

/*
 * The kernel has no use any more for memory it has had since its start, and gets it back never.
 * Returns how many pages went.
 */
extern uint32_t hosted_memory_retire(vm_offset_t address, vm_size_t length);

/* Has a thread give the host each piece that is free as a whole, when nothing else is to run. */
extern void hosted_pages_giver_start(void);

extern void hosted_pages_count(struct hosted_pages_counts *counts);

__END_DECLS

#endif /* _HOSTED_HOSTED_PAGES_H_ */

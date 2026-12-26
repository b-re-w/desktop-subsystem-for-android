/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The pages whose bytes are in the memory of a program's own process (hosted_owners.c).
 *
 * Everything here takes physical page numbers and addresses. The caller has the page: it allocated
 * it, or holds what keeps it from being freed.
 */
#ifndef _HOSTED_HOSTED_OWNERS_H_
#define _HOSTED_HOSTED_OWNERS_H_

#include <stdbool.h>
#include <stdint.h>
#include <mach/vm_types.h>
#include <i386/pmap.h>
#include <sys/cdefs.h>

__BEGIN_DECLS

/* Whether the bytes of the page at `pa` are anywhere but in the kernel's memory. */
extern bool hosted_page_elsewhere(pmap_paddr_t pa);
/* The same, and they are not lost with the process they were in. */
extern bool hosted_page_away(pmap_paddr_t pa);

/*
 * Has the bytes of the page at `pa` be in the kernel's memory, for good. False when the host has no
 * memory for them. May be called with any lock held.
 */
extern bool hosted_page_bring(pmap_paddr_t pa);

/*
 * The same, and it waits for the host to have memory. Who cannot wait ends the kernel then: it has a
 * lock that spins, or interrupts are off.
 */
extern void hosted_page_here(pmap_paddr_t pa);

/* Where the kernel has the byte at `pa`, after hosted_page_here(). It is phystokv(). */
extern vm_offset_t hosted_page_address(pmap_paddr_t pa);

/* The kernel took the page for itself, and may write to it. */
extern void hosted_page_taken(ppnum_t page);

/* The page is a new one of zeros for a program. Nobody writes them: the host has them. */
extern void hosted_page_new(ppnum_t page);

/*
 * The page `to`, which was just taken for the program of `space`, gets a copy of `from`, in that
 * program's process. False when it did not, and the caller copies.
 */
extern bool hosted_page_copied(ppnum_t to, ppnum_t from, unsigned long space);

/*
 * The page, which the kernel filled and which only the program of `space` is about to have, goes into
 * its process. Nothing maps it now. It stays where it is when the host cannot.
 */
extern void hosted_page_home(ppnum_t page, unsigned long space);

/*
 * The page `to`, which was just taken, gets what is in `from`, which nothing maps, and is where
 * `from` was. False, with nothing done, when the host has no memory for it.
 */
extern bool hosted_page_moved(ppnum_t to, ppnum_t from);

/*
 * Copies `length` bytes inside a page that is elsewhere, at `pa`, to or from memory of the kernel's
 * that stays while this runs. False when nothing was copied: the caller has the page brought.
 */
extern bool hosted_page_reach(pmap_paddr_t pa, void *bytes, vm_size_t length, bool write);

/* Copies inside pages, wherever either is. The bytes at `to` are in the kernel's memory after it. */
extern void hosted_copy_physical(pmap_paddr_t from, pmap_paddr_t to, vm_size_t length);

/*
 * Where the kernel can read the whole page: in its memory, or at `room`, which has room for a page and
 * gets a copy of one that is elsewhere, so that the page stays there.
 */
extern void *hosted_page_read(ppnum_t page, void *room);

/* Pages that come free. Those that follow each other are told to the host at once. */
struct hosted_freed {
	ppnum_t first;
	uint32_t count;
};
extern void hosted_page_freed(struct hosted_freed *freed, ppnum_t page);
extern void hosted_pages_freed(struct hosted_freed *freed);

/*
 * The first and the last page of those whose entries come and go with that of `page`. The second lets go of
 * the entries, when all of them are free and nobody can take one meanwhile.
 */
extern bool hosted_owners_part(ppnum_t page, ppnum_t *first, ppnum_t *last);
extern void hosted_owners_leave(ppnum_t first, ppnum_t last);

/* Prints where programs' pages were. */
extern void hosted_owners_report(void);

__END_DECLS

#endif /* _HOSTED_HOSTED_OWNERS_H_ */

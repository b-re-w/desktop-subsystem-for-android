/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_REFUSED_H
#define _ASM_HOSTED_REFUSED_H

#include <linux/compiler.h>
#include <linux/gfp_types.h>
#include <linux/types.h>

/* What the private field of a page says whose memory the host refused as it was allocated. */
#define HOSTED_REFUSED	0x7265667573656400UL

/* How far one caller is with a refusal. All zeros at its start. */
struct hosted_refusal {
	unsigned int steps;
	unsigned int reclaimed;
	unsigned int reported;
	unsigned int waited;
};

/*
 * Has `length` bytes of the kernel's memory from byte `at` be there. False when the host has no
 * more to give. From any context.
 */
bool hosted_commit(unsigned long at, unsigned long length);

/*
 * `gfp` with what keeps memory that programs may be given out of the blocks of 2 MiB that the kernel's own is in
 * (mm/own.c). A caller says that it may be a program's by __GFP_HIGHMEM: binder does of its buffers, and pipes,
 * and so does what is lent to programs of the host (net/link.c).
 */
extern bool hosted_wide;
static inline gfp_t hosted_apart(gfp_t gfp)
{
	if (READ_ONCE(hosted_wide) && (gfp & (__GFP_HIGHMEM | __GFP_MOVABLE | __GFP_RECLAIMABLE)) == __GFP_HIGHMEM)
		gfp |= __GFP_MOVABLE;
	return gfp;
}

struct page;
/* Whether the page is in memory that guest processes are given 2 MiB of at a time (mm/own.c). */
bool hosted_is_wide(const struct page *page);
/* The host has the `length` bytes from byte `at` back. */
void hosted_wide_goes(unsigned long at, unsigned long length);

/* Has the memory of the pages of records from `address` be there, for mm/records.c, the same way. */
bool hosted_commit_records(unsigned long address, unsigned long length);

/*
 * One step towards the host having memory for an allocation of 2^`order` pages it refused: the
 * kernel frees some of its own, gives back what is free, waits for a program that is ending, or
 * ends one, in that order. It may sleep. True when the caller is to try again, false when the
 * allocation is to fail, which is never for __GFP_NOFAIL.
 */
bool hosted_refusal_step(gfp_t gfp, unsigned int order, struct hosted_refusal *refusal);

/*
 * The same from where nothing may sleep: a work item makes room. With `must`, whoever asks can do
 * nothing but ask again, so a program ends for it if nothing else helps.
 */
void hosted_refused_ask(bool must);

/*
 * What hosted_refusal_step() waits for is done: the host got memory back, a round of reports is over,
 * a guest process ended (HOSTED_IRQ_ROOM), or its memory was taken from it.
 */
void hosted_room_came(void);

/*
 * Asks the host to end the processes of programs that ended which nobody asked it for yet, and
 * whether it still is to be asked for one (mm/space.c). Their memory is on its way.
 */
void hosted_spaces_end(void);
bool hosted_spaces_ending(void);

/* What memory_room() says: none, there is, or a process that ends still has it. */
#define HOSTED_ROOM_NONE	0UL
#define HOSTED_ROOM_THERE	1UL
#define HOSTED_ROOM_COMING	2UL
unsigned long hosted_room(unsigned long length);

/*
 * In a kernel with CONFIG_HOSTED_TEST_MEMORY: the test (mm/refused_test.c) has the host refuse the
 * calling task everything, also what is there already, until the kernel ends a program for it, or a
 * second one, or until it is turned off.
 */
enum hosted_test_refuse {
	HOSTED_TEST_GIVES,
	HOSTED_TEST_REFUSES,
	HOSTED_TEST_UNTIL_KILLED,
	HOSTED_TEST_UNTIL_SECOND,
};
void hosted_test_refuse(enum hosted_test_refuse how);
/* The program that was ended last for the host, and how many were. */
int hosted_test_killed(pid_t *last);
/* How many waits reached their deadline: nothing said that what they waited for was done. */
int hosted_test_overdue(void);
#ifdef CONFIG_HOSTED_TEST_MEMORY
bool hosted_test_refuses(void);
#else
static inline bool hosted_test_refuses(void)
{
	return false;
}
#endif

#endif

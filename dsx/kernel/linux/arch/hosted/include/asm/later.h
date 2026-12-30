/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_LATER_H
#define _ASM_HOSTED_LATER_H

/*
 * What a call writes to its program in several short pieces goes there at once, as the call ends (mm/later.c).
 *
 * In the kernel's process each such write is a call of the host's, which takes as long for four bytes as for a
 * page. A call of binder's writes a command, what comes with it, and how much it wrote, each by itself, and
 * epoll two words for each event.
 */

#include <linux/types.h>

#define HOSTED_LATER_PIECES	2
/* A command of binder's with a transaction and one or two short ones before it, or ten events. */
#define HOSTED_LATER_BYTES	120

/* On the kernel stack of a task for as long as its call takes (thread_struct's `later`). */
struct hosted_later {
	unsigned int count;
	/* The program did not get all of it. */
	bool lost;
	/*
	 * The call is one of binder's whose task sent a request and has nothing to do before the answer, so that
	 * it sleeps next (kernel/carries.c).
	 */
	bool waits;
	struct hosted_later_piece {
		unsigned long at;
		unsigned int length;
		u8 bytes[HOSTED_LATER_BYTES];
	} pieces[HOSTED_LATER_PIECES];
};

/* Whether the call `number` with `arguments` is one of those. Then from here until hosted_later_ends(). */
bool hosted_later_begins(struct hosted_later *later, long number, const unsigned long *arguments);
/* What the call returns, for which it had `result`: -EFAULT where the program did not get what it wrote. */
long hosted_later_ends(struct hosted_later *later, long result);
/*
 * The current task is about to write `count` bytes to its program from `address` on. Whether they can be kept,
 * for hosted_later_keeps(). What was kept goes to the program first where the two would come in each other's way.
 */
bool hosted_later_may(unsigned long address, unsigned long count);
/* Keeps them. They follow each other for one hosted_later_may(), and the program may be written to there. */
void hosted_later_keeps(unsigned long address, const void *bytes, unsigned long count);
/* What was kept goes to the program now: the call is to read there, or writes there by itself. */
void hosted_later_goes(void);
#ifdef CONFIG_HOSTED_TEST_SPENT
/* Says how many writes were kept, and in how many the program had them. */
void hosted_later_say(void);
#endif

#endif

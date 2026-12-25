// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The room that the guest's files take of the host's volume.
 *
 * The host is asked when a program asks for the free room, which the guest's system does when the host
 * says that its volume changed, and by a write when files have taken a step since the last answer. An
 * answer is as old as that step at most, however long ago it was: a program of the host may have
 * filled the volume since, also through a file it keeps open, which the host says nothing of until it
 * is closed. So files take no more than a step of what is the host's, and one call of the host is made
 * for each step that is written.
 */

#include <linux/errno.h>
#include <linux/minmax.h>

#include "taken.h"

/* Asks the host. Returns how far files may go by the answer, in bytes taken, in `limit`. */
static long taken_limit(struct taken *taken, taken_ask_t ask, void *of, unsigned long *total,
			unsigned long *free, u64 *before, u64 *limit)
{
	u64 waiting = 0;
	long answer;

	/*
	 * Read before the host is asked: what is taken meanwhile may be gone from what it says is
	 * free too, and then counts twice, never not at all.
	 */
	*before = atomic64_read_acquire(&taken->bytes);
	answer = ask(of, &waiting, total, free);
	if (answer)
		return answer;
	*free = *free > HOST_KEEPS + waiting ? *free - HOST_KEEPS - waiting : 0;
	*limit = *before + *free;
	return 0;
}

long taken_look(struct taken *taken, taken_ask_t ask, void *of, unsigned long *total,
		unsigned long *free)
{
	u64 before, limit;
	long answer = taken_limit(taken, ask, of, total, free, &before, &limit);

	if (!answer)
		WRITE_ONCE(taken->most, min(limit, before + TAKEN_STEP));
	return answer;
}

/* Takes `length` when all that is taken comes to no more than `most` then, and says what it comes to. */
static bool taken_add(struct taken *taken, u64 length, u64 most, u64 *now)
{
	s64 before = atomic64_read(&taken->bytes);

	do {
		*now = before + length;
		if (*now > most)
			return false;
	} while (!atomic64_try_cmpxchg(&taken->bytes, &before, *now));
	return true;
}

long taken_take(struct taken *taken, u64 length, taken_ask_t ask, void *of)
{
	unsigned long total, free;
	u64 before, limit, now;
	long answer;

	if (!length || taken_add(taken, length, READ_ONCE(taken->most), &now))
		return 0;
	answer = taken_limit(taken, ask, of, &total, &free, &before, &limit);
	if (answer)
		return answer;
	if (!taken_add(taken, length, limit, &now))
		return -ENOSPC;
	/* One that takes more than a step has what the host said just now. */
	WRITE_ONCE(taken->most, min(limit, max(before + TAKEN_STEP, now)));
	return 0;
}

void taken_back(struct taken *taken, u64 length)
{
	atomic64_sub(length, &taken->bytes);
}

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
 *
 * A disk keeps some of its room for the system: programs are refused it, and are told of so much less. So
 * the system goes on when programs have filled the rest.
 *
 * What files let go of is the host's again only a while later (data.c). Who asks how much is free is told of it
 * at once, as a disk's file system tells: Android removes files until enough is free, and would remove more
 * than it has to. It is not given to anybody before the host has it.
 */

#include <linux/errno.h>
#include <linux/minmax.h>

#include "taken.h"

/* How far files may go by an answer of the host, in bytes taken. */
struct limit {
	u64 before;
	/* For any program, and for one that may have all there is. */
	u64 most, all;
};

static long taken_limit(struct taken *taken, taken_ask_t ask, void *of, struct taken_answer *answer,
			struct limit *limit)
{
	u64 others, all;
	long error;

	/*
	 * Read before the host is asked: what is taken meanwhile may be gone from what it says is
	 * free too, and then counts twice, never not at all.
	 */
	limit->before = atomic64_read_acquire(&taken->bytes);
	error = ask(of, answer);
	if (error)
		return error;
	others = HOST_KEEPS + answer->waiting;
	all = answer->free + answer->coming;
	answer->free = answer->free > others ? answer->free - others : 0;
	/* What of it is not needed for the others. */
	answer->coming = all > others ? all - others - answer->free : 0;
	limit->all = limit->before + answer->free;
	limit->most = limit->before + (answer->free > answer->kept ? answer->free - answer->kept : 0);
	return 0;
}

/* Until the host is asked again files go to `upto`, where the limit is not before that. */
static void taken_go(struct taken *taken, const struct limit *limit, u64 upto)
{
	WRITE_ONCE(taken->most, min(limit->most, upto));
	WRITE_ONCE(taken->all, min(limit->all, upto));
}

long taken_look(struct taken *taken, taken_ask_t ask, void *of, struct taken_answer *answer)
{
	struct limit limit;
	long error = taken_limit(taken, ask, of, answer, &limit);

	if (error)
		return error;
	taken_go(taken, &limit, limit.before + TAKEN_STEP);
	answer->free += answer->coming;
	return 0;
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

long taken_take(struct taken *taken, u64 length, taken_ask_t ask, taken_may_t may, void *of)
{
	struct taken_answer answer = {};
	u64 most = READ_ONCE(taken->most), all = READ_ONCE(taken->all), now;
	struct limit limit;
	long error;

	if (!length || taken_add(taken, length, most, &now))
		return 0;
	if (now <= all && may(of) && taken_add(taken, length, all, &now))
		return 0;
	error = taken_limit(taken, ask, of, &answer, &limit);
	if (error)
		return error;
	if (!taken_add(taken, length, limit.most, &now) &&
	    (now > limit.all || !may(of) || !taken_add(taken, length, limit.all, &now)))
		return -ENOSPC;
	/* One that takes more than a step has what the host said just now. */
	taken_go(taken, &limit, max(limit.before + TAKEN_STEP, now));
	return 0;
}

void taken_back(struct taken *taken, u64 length)
{
	atomic64_sub(length, &taken->bytes);
}

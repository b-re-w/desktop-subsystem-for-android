// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr4_bytes_are_copied_and_set_right_at_every_length_and_place
 *
 * memcpy(), memmove() and memset() of the processor (memcpy_<cpu>.S, memset_<cpu>.S) do what a loop over
 * the bytes does, for every short length and those about each of their bounds, wherever in a word the
 * bytes begin, and for bytes that move by a little either way. Nothing beside them changes.
 */

#include <linux/init.h>
#include <linux/printk.h>
#include <linux/slab.h>
#include <linux/string.h>

/* The longest that is tried, and the room on both sides, which has to stay as it is. */
#define MOST	(2 * PAGE_SIZE + 9)
#define SIDE	80UL
#define ROOM	(MOST + 2 * SIDE)

/* How much of that the length that is tried needs. */
static size_t room __initdata;

static const unsigned int lengths[] __initconst = {
	127, 128, 129, 191, 192, 193, 255, 256, 257, 263, 264, 265, 320, 1023, 1024, 1031,
	PAGE_SIZE - 1, PAGE_SIZE, PAGE_SIZE + 1, MOST,
};

static u8 __init byte_at(size_t at)
{
	return at * 7 + at / 251 + 1;
}

static void __init fill(u8 *bytes)
{
	size_t at;

	for (at = 0; at < room; at++)
		WRITE_ONCE(bytes[at], byte_at(at));
}

/*
 * Whether `bytes` holds what fill() put there but for `length` bytes from `to`, which are those that were
 * at `from`, or `set` where that is not negative.
 */
static bool __init right(const u8 *bytes, size_t to, size_t from, size_t length, int set)
{
	size_t at;

	for (at = 0; at < room; at++) {
		u8 wanted = byte_at(at);

		if (at >= to && at - to < length)
			wanted = set < 0 ? byte_at(at - to + from) : set;
		if (READ_ONCE(bytes[at]) != wanted)
			return false;
	}
	return true;
}

static const char *__init tried(u8 *one, u8 *other, size_t length)
{
	/* How far the bytes move: words, lines, and less than either. */
	static const int moves[] __initconst = { 1, 7, 8, 9, 16, 31, 33, 64, 71 };
	size_t to, from, at;

	room = length + 2 * SIDE;
	for (to = SIDE; to < SIDE + 8; to++) {
		for (from = SIDE; from < SIDE + 8; from += 3) {
			fill(one);
			fill(other);
			if (memcpy(other + to, one + from, length) != other + to ||
			    !right(other, to, from, length, -1) || !right(one, 0, 0, 0, -1))
				return "memcpy";
		}
		fill(one);
		if (memset(one + to, 0x1a5, length) != one + to || !right(one, to, 0, length, 0xa5))
			return "memset";
		fill(one);
		if (memset(one + to, 0, length) != one + to || !right(one, to, 0, length, 0))
			return "memset to zero";
	}
	for (at = 0; at < ARRAY_SIZE(moves); at++) {
		fill(one);
		if (memmove(one + SIDE + moves[at], one + SIDE, length) != one + SIDE + moves[at] ||
		    !right(one, SIDE + moves[at], SIDE, length, -1))
			return "memmove to behind";
		fill(one);
		if (memmove(one + SIDE - moves[at], one + SIDE, length) != one + SIDE - moves[at] ||
		    !right(one, SIDE - moves[at], SIDE, length, -1))
			return "memmove to before";
	}
	return NULL;
}

static int __init bytes_test(void)
{
	u8 *one = kmalloc(ROOM, GFP_KERNEL), *other = kmalloc(ROOM, GFP_KERNEL);
	const char *wrong = one && other ? NULL : "memory for it";
	size_t length = 0, at;

	for (length = 0; !wrong && length <= 100; length++)
		wrong = tried(one, other, length);
	for (at = 0; !wrong && at < ARRAY_SIZE(lengths); at++) {
		length = lengths[at];
		wrong = tried(one, other, length);
	}
	kfree(other);
	kfree(one);
	if (wrong)
		pr_info("hosted_bytes: FAILED: %s of %zu bytes\n", wrong, length);
	else
		pr_info("hosted_bytes: PASSED: bytes are copied and set right at every length\n");
	return 0;
}
late_initcall(bytes_test);

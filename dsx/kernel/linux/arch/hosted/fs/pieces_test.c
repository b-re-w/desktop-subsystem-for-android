// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * xfr38_who_looks_for_a_piece_as_it_goes_has_it_shown_again
 *
 * A piece of a file is to go, and nobody uses it. Just then somebody looks for it, finds where it is shown, and
 * stands still here until it is gone. A read went on with the place all the same, where the host shows nothing any
 * more, and failed with EFAULT.
 *
 * The file is this test's own: the host's calls for it are answered here, and nobody touches what is shown. The work
 * that takes pieces away is the kernel's. It is given two pieces. As it says what became of the first it has looked
 * at all who use the second, and waits until that one was looked for.
 */

#include <linux/completion.h>
#include <linux/dax.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/printk.h>

#include <asm/host.h>

#include "pieces.h"
#include "places.h"

/* No number that the host gives an open file. */
#define OURS	(1UL << 62)
/* The piece that is looked for, and the other one. */
#define LOOKED	0
#define OTHER	1
#define PIECES	2

/* It stays: another processor may read it. */
static struct hosted_host answers;
static const struct hosted_host *real;

static struct pieces file;
/* Where the host shows each, or 0, and how often it was asked to. */
static unsigned long shown_at[PIECES], shows[PIECES];
static bool was_given, stood, went;

static DECLARE_COMPLETION(is_to_go);
static DECLARE_COMPLETION(was_looked);
static DECLARE_COMPLETION(is_over);

static long answer_ready(unsigned long open, unsigned long at, unsigned long length, unsigned long *asked)
{
	return open == OURS ? 1 : real->file_ready(open, at, length, asked);
}

static long answer_show(unsigned long open, unsigned long name, unsigned long from, unsigned long at,
			unsigned long write)
{
	unsigned long piece = from >> PIECE_SHIFT;

	if (open != OURS)
		return real->file_show(open, name, from, at, write);
	shown_at[piece] = at;
	shows[piece]++;
	return 1L << PIECE_SHIFT;
}

static void answer_hide(unsigned long at)
{
	unsigned long piece;

	for (piece = 0; piece < PIECES; piece++) {
		if (shown_at[piece] == at) {
			shown_at[piece] = 0;
			return;
		}
	}
	real->file_hide(at);
}

static long answer_goes(unsigned long open, unsigned long *numbers, unsigned long capacity)
{
	if (open != OURS)
		return real->file_goes(open, numbers, capacity);
	if (was_given)
		return 0;
	was_given = true;
	numbers[0] = OTHER;
	numbers[1] = LOOKED;
	return PIECES;
}

static void answer_left(unsigned long open, unsigned long piece, unsigned long gone)
{
	if (open != OURS) {
		real->file_left(open, piece, gone);
	} else if (piece == OTHER) {
		complete(&is_to_go);
		wait_for_completion(&was_looked);
	} else {
		went = gone;
		complete(&is_over);
	}
}

static void answer_used(unsigned long open, unsigned long piece, unsigned long ends)
{
	if (open != OURS)
		real->file_used(open, piece, ends);
}

static void stand(struct pieces *pieces, unsigned long number)
{
	if (pieces != &file || number != LOOKED || stood)
		return;
	stood = true;
	complete(&was_looked);
	wait_for_completion(&is_over);
}

/* As a read of the file does, which copies before it ends. Whether the piece is shown where it was told. */
static bool reads(unsigned long piece)
{
	int id = dax_read_lock();
	void *address = NULL;
	bool right;

	right = pieces_access(&file, piece * PIECE_PAGES, &address, NULL) > 0 && shown_at[piece] &&
		address == __va(shown_at[piece]);
	dax_read_unlock(id);
	return right;
}

static const char *__init looked_as_it_goes(void)
{
	bool right;

	if (!reads(LOOKED) || !reads(OTHER))
		return "a piece was not shown";
	hosted_goes_interrupt();
	wait_for_completion(&is_to_go);
	WRITE_ONCE(hosted_pieces_looked, stand);
	right = reads(LOOKED);
	WRITE_ONCE(hosted_pieces_looked, NULL);
	if (!stood || !went)
		return "the piece did not go as it was looked for";
	if (!right)
		return "a piece that went was read where nothing is shown";
	if (shows[LOOKED] != 2)
		return "the piece was not shown again once";
	return NULL;
}

static int __init pieces_test(void)
{
	const char *wrong = "the host shows no files";

	if (places_exist()) {
		real = hosted_host;
		answers = *real;
		answers.file_ready = answer_ready;
		answers.file_show = answer_show;
		answers.file_hide = answer_hide;
		answers.file_goes = answer_goes;
		answers.file_left = answer_left;
		answers.file_used = answer_used;
		smp_store_release(&hosted_host, &answers);
		pieces_start(&file, OURS, PIECES * PIECE_PAGES, "hosted_pieces");
		wrong = pieces_come(&file) ? "there was no memory for the file" : looked_as_it_goes();
		/* Waits for the work that takes pieces away. */
		pieces_end(&file);
		smp_store_release(&hosted_host, real);
	}
	pr_info("hosted_pieces: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "a piece that went as it was looked for was shown again");
	return 0;
}
late_initcall_sync(pieces_test);

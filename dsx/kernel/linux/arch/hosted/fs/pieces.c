// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Files of the host whose pages the kernel uses as they are in the host's cache.
 *
 * The host shows the pages 64 KiB at a time (places.c), when the first of them is asked for, and
 * they stay shown until the file is not used any more: nobody says when the last use of one is
 * over, and the memory is the host's cache, which it takes back without asking. What stays is the
 * records of the pages.
 */

#define pr_fmt(fmt) "hosted_file: " fmt

#include <linux/err.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/printk.h>

#include <asm/host.h>

#include "pieces.h"
#include "places.h"

void pieces_start(struct pieces *pieces, unsigned long open, unsigned long pages,
		  const char *name)
{
	pieces->open = open;
	pieces->pages = pages;
	pieces->name = name;
	xa_init(&pieces->shown);
	mutex_init(&pieces->showing);
}

/* Has the host show piece `number`, and returns its place, or an error. */
static long piece_show(struct pieces *pieces, unsigned long number)
{
	long place = place_take();
	long shown;
	int error;

	if (place < 0) {
		pr_err_ratelimited("%s: no place to show bytes %lu to %lu of its file in: %ld\n",
				   pieces->name, number << PIECE_SHIFT,
				   (number + 1) << PIECE_SHIFT, place);
		return place;
	}
	shown = hosted_host->file_show(pieces->open, (unsigned long)pieces,
				       number << PIECE_SHIFT, place_at(place), false);
	if (shown <= 0) {
		pr_err_ratelimited("%s: the host does not show bytes %lu to %lu of its file: %ld\n",
				   pieces->name, number << PIECE_SHIFT,
				   (number + 1) << PIECE_SHIFT, shown);
		place_give(place);
		return shown ?: -EIO;
	}
	error = -EIO;
	/* Less than the file had when it was opened: somebody else made it shorter. */
	if (shown >> PAGE_SHIFT >= min(PIECE_PAGES, pieces->pages - number * PIECE_PAGES))
		error = xa_err(xa_store(&pieces->shown, number, xa_mk_value(place), GFP_NOFS));
	else
		pr_err_ratelimited("%s: the host shows %ld bytes from byte %lu of its file, fewer than it had there\n",
				   pieces->name, shown, number << PIECE_SHIFT);
	if (error) {
		hosted_host->file_hide(place_at(place));
		place_give(place);
		return error;
	}
	return place;
}

static long piece_place(struct pieces *pieces, unsigned long number)
{
	void *entry = xa_load(&pieces->shown, number);
	long place;

	if (entry)
		return xa_to_value(entry);
	mutex_lock(&pieces->showing);
	entry = xa_load(&pieces->shown, number);
	place = entry ? xa_to_value(entry) : piece_show(pieces, number);
	mutex_unlock(&pieces->showing);
	return place;
}

long pieces_access(struct pieces *pieces, pgoff_t page, void **address, unsigned long *pfn)
{
	unsigned long within = page % PIECE_PAGES;
	unsigned long at;
	long place;

	if (page >= pieces->pages)
		return -ERANGE;
	place = piece_place(pieces, page / PIECE_PAGES);
	if (place < 0)
		return place;
	at = place_at(place) + (within << PAGE_SHIFT);
	if (address)
		*address = __va(at);
	if (pfn)
		*pfn = at >> PAGE_SHIFT;
	return min(PIECE_PAGES - within, pieces->pages - page);
}

void pieces_end(struct pieces *pieces)
{
	unsigned long number;
	void *entry;

	xa_for_each(&pieces->shown, number, entry) {
		hosted_host->file_hide(place_at(xa_to_value(entry)));
		place_give(xa_to_value(entry));
	}
	xa_destroy(&pieces->shown);
}

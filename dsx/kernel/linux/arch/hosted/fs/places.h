/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Places behind the kernel's memory, each for one piece of a host file (places.c).
 */
#ifndef _HOSTED_PLACES_H
#define _HOSTED_PLACES_H

#include <linux/mm.h>

/* A piece is the least of a file that the host shows. */
#define PIECE_SHIFT	16
#define PIECE_PAGES	(1UL << (PIECE_SHIFT - PAGE_SHIFT))

#ifdef CONFIG_HOSTED_WASM
/* A browser shows no file in the kernel's memory. */
static inline bool places_exist(void)
{
	return false;
}

static inline long place_take(void)
{
	return -ENODEV;
}

static inline void place_give(unsigned long place)
{
}

static inline unsigned long place_at(unsigned long place)
{
	return 0;
}
#else
/* Whether the host shows files at all. */
bool places_exist(void);

/* A place that nothing is shown in, as its number, or an error. */
long place_take(void);

/* Gives a place back, in which nothing is shown any more. */
void place_give(unsigned long place);

/* Where a place is, from the start of physical memory. */
unsigned long place_at(unsigned long place);
#endif

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_OWN_H
#define _ASM_HOSTED_OWN_H

#include <linux/types.h>

/* Whether the bytes of the page at `page` are in a process's memory: see mm/own.c. */
bool hosted_page_elsewhere(const void *page);

struct mm_struct;

#ifdef CONFIG_HOSTED_DATA
/*
 * Whether the page at `page`, which a process maps or the caller holds, is one of the cache of a
 * file of hosted_data (fs/data.c): what is in it is for the processes that map it alone.
 */
bool hosted_data_page(const void *page);
#else
static inline bool hosted_data_page(const void *page)
{
	return false;
}
#endif

/*
 * The kernel is done with the page at `page` of its memory, which processes have in theirs: the
 * host does not count it as the kernel's process's any more, until the kernel touches it again.
 */
void hosted_page_rest(const void *page);

/*
 * Whether the bytes of the page at `page` are in the memory of another process than that of
 * `mm`: a page of a file's cache that `mm` maps as well has to be in the kernel's memory first.
 */
bool hosted_page_elsewhere_for(const void *page, struct mm_struct *mm);

/* Lets go of the pieces of memory that held pages of `mm` alone, as it ends: see mm/own.c. */
void hosted_own_pieces_end(struct mm_struct *mm);

#endif

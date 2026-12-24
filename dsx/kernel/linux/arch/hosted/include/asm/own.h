/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_OWN_H
#define _ASM_HOSTED_OWN_H

#include <linux/types.h>

/* Whether the bytes of the page at `page` are in a process's memory: see mm/own.c. */
bool hosted_page_elsewhere(const void *page);

/* hosted_page_here() from where nothing may sleep: false when the host has no memory for it. */
bool hosted_page_bring(const void *page);

/*
 * Has the host copy the page at `from`, whose bytes are in the running process's memory, to the
 * one at `to`, which is new and that process's own as well, where the task fills such pages.
 * False when it does not, or the page is for something else: the caller copies then.
 */
bool hosted_page_filled(void *to, const void *from);

struct mm_struct;
struct page;
struct scatterlist;

/*
 * Gives the host back what it keeps of who has the pages of the `count` free blocks in `list`,
 * which the caller has to itself. May sleep: see mm/own.c.
 */
void hosted_owners_give_back(struct scatterlist *list, unsigned int count);

/* How many parts of the entries of who has a page the host holds memory for. */
unsigned long hosted_owners_there(void);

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

/*
 * Reads or writes (FOLL_WRITE) the `len` bytes from `address` on, no further than the end of that
 * page, where the process of `mm` has them. How many that were: 0 where the page is not in a
 * process's memory, or the kernel's own way (get_user_pages) is to say what is wrong with it.
 */
int hosted_remote_bytes(struct mm_struct *mm, unsigned long address, void *buf, int len,
			unsigned int gup_flags);

/* Lets go of the pieces of memory that held pages of `mm` alone, as it ends: see mm/own.c. */
void hosted_own_pieces_end(struct mm_struct *mm);

/* Lets go of the pages of `mm` that were lent and still held, as it ends: see mm/own.c. */
void hosted_held_end(struct mm_struct *mm);

/*
 * The calling task looks again at the pages it lent the kernel that were held still when it last
 * returned to its program. For kernel/guest.c, after the program ran, when home_left says so.
 */
void hosted_look_home(void);
/* The calling task ends, and leaves that to another thread of its process. */
void hosted_look_home_end(void);
/*
 * Before the current process has a driver of the host's use memory by its address: from then on
 * a page of the process's never serves another while the driver may hold it. See mm/own.c.
 */
int hosted_space_held(void);

#endif

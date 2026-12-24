/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_OWN_H
#define _ASM_HOSTED_OWN_H

#include <linux/types.h>

/* Whether the bytes of the page at `page` are in a process's memory: see mm/own.c. */
bool hosted_page_elsewhere(const void *page);

struct mm_struct;

/* Lets go of the pieces of memory that held pages of `mm` alone, as it ends: see mm/own.c. */
void hosted_own_pieces_end(struct mm_struct *mm);

/*
 * Before the current process has a driver of the host's use memory by its address: from then on
 * a page of the process's never serves another while the driver may hold it. See mm/own.c.
 */
int hosted_space_held(void);

#endif

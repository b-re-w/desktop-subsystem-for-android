// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The marks of an entry for a page of a file that is a page of a device (DAX), which only the
 * kernel's own fs/dax.c knows: it is read here for the numbers alone (dax-offsets.h), and
 * nothing of this file is in the kernel.
 */

#include <linux/kbuild.h>
#include <../fs/dax.c>

void dax_offsets(void);
void dax_offsets(void)
{
	DEFINE(DAX_ENTRY_ZERO, DAX_ZERO_PAGE);
	DEFINE(DAX_ENTRY_EMPTY, DAX_EMPTY);
	DEFINE(DAX_ENTRY_SHIFT, DAX_SHIFT);
	/* Of one page, that nobody changes now. */
	DEFINE(DAX_ENTRY_OTHER, DAX_LOCKED | DAX_PMD | DAX_ZERO_PAGE | DAX_EMPTY);
}

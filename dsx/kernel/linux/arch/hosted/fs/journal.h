/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_JOURNAL_H
#define _HOSTED_JOURNAL_H

#include <linux/jbd2.h>

/*
 * Lets go of the pages that the cache of `journal`'s disk has for the journal's blocks from `from`
 * up to `to`, which may lie before it: the journal goes on at its first block after its last. Says
 * how many went.
 */
unsigned long hosted_journal_rest(journal_t *journal, unsigned long from, unsigned long to);

#endif

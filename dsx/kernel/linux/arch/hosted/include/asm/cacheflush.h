/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CACHEFLUSH_H
#define _ASM_HOSTED_CACHEFLUSH_H

/*
 * There is no cache to flush. The kernel calls flush_cache_vmap once it has written a new
 * mapping of its own into its page tables, which is when the host process has to learn of
 * it: no processor reads those tables.
 */
void flush_cache_vmap(unsigned long start, unsigned long end);
#define flush_cache_vmap flush_cache_vmap

#include <asm-generic/cacheflush.h>

#endif

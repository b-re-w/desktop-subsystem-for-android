/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_STRING_H
#define _ASM_HOSTED_STRING_H

#include <linux/types.h>

/*
 * The kernel copies and clears bytes with the processor's own instructions (lib/). Without these it has
 * lib/string.c's, which go a byte at a time.
 */
#define __HAVE_ARCH_MEMCPY
void *memcpy(void *to, const void *from, size_t count);
#define __HAVE_ARCH_MEMMOVE
void *memmove(void *to, const void *from, size_t count);
#define __HAVE_ARCH_MEMSET
void *memset(void *to, int byte, size_t count);

#endif

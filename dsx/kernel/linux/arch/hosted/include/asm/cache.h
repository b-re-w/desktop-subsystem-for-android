/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CACHE_H
#define _ASM_HOSTED_CACHE_H

/* The cache line of the x86-64 and ARM64 processors the kernel's code runs on. */
#define L1_CACHE_SHIFT	6
#define L1_CACHE_BYTES	(1 << L1_CACHE_SHIFT)

#endif

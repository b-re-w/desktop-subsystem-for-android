/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SPARSEMEM_H
#define _ASM_HOSTED_SPARSEMEM_H

/*
 * Physical memory counts in sections, and each section that has memory has the kernel's
 * records of its pages (struct page). The records of 128 MiB are 2 MiB, which is what the kernel
 * sets aside for a section at the least as it starts: with smaller ones it would set aside more
 * than the records take, and allocate from beyond it. Physical addresses go up to 1 TiB.
 */
#define SECTION_SIZE_BITS	27
#define MAX_PHYSMEM_BITS	40

#endif

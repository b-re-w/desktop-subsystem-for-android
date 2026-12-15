/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SPARSEMEM_H
#define _ASM_HOSTED_SPARSEMEM_H

/*
 * Physical memory counts in sections, and each section that has memory has the kernel's
 * records of its pages (struct page). 16 MiB is small enough that the records of a kernel with
 * little memory are not more than that memory needs. Physical addresses go up to 1 TiB.
 */
#define SECTION_SIZE_BITS	24
#define MAX_PHYSMEM_BITS	40

#endif

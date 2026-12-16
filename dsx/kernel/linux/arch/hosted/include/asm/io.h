/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_IO_H
#define _ASM_HOSTED_IO_H

/*
 * Memory of devices. There is none: the kernel's devices are calls to the host. So whoever
 * asks for some is told that there is none, and drivers whose device is all software, as a
 * graphics card that only holds pictures, can still be part of the kernel.
 */

#include <linux/types.h>

#define ioremap ioremap
static inline void __iomem *ioremap(phys_addr_t address, size_t size)
{
	return NULL;
}

#define iounmap iounmap
static inline void iounmap(volatile void __iomem *address)
{
}

#include <asm-generic/io.h>

#endif

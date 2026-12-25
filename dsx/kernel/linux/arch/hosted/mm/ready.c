// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Which parts of the kernel's memory the host has something behind, for code in a compartment.
 *
 * The host says it in a table of its own (memory_ready), which the kernel looks at for each page that
 * it allocates. No compartment has that table, so each such call would leave its compartment there and
 * go on outside, though nearly every page is in a part that has long been ready.
 *
 * So the kernel keeps a bit for each part that it found ready while it had a page there. A bit is only
 * ever set by who has such a page, which keeps the part from going, and is cleared before the host is
 * asked to close the part, by who has all of the part. A part whose bit is clear may be ready all the
 * same: the host's table is read then, outside. So the bits need no lock, and a wrong answer costs the
 * way out and no more.
 *
 * They take 2 KiB for each GiB of memory, and are there only where the kernel's code runs in
 * compartments.
 */

#include <linux/bitops.h>
#include <linux/bitmap.h>
#include <linux/cache.h>
#include <linux/init.h>
#include <linux/math.h>
#include <linux/memblock.h>

#include <asm/host.h>
#include <asm/inside.h>
#include <asm/ready.h>

/* NULL where no code of the kernel's runs in a compartment. */
static unsigned long *known __ro_after_init;

int __init hosted_ready_start(void)
{
	if (!hosted_host->inside || !hosted_host->memory_ready)
		return 0;
	known = memblock_alloc(BITS_TO_LONGS(DIV_ROUND_UP(hosted_host->memory_size,
							  1UL << HOSTED_READY_SHIFT)) * sizeof(long),
			       SMP_CACHE_BYTES);
	return known ? 0 : -ENOMEM;
}

bool hosted_part_known(unsigned long at)
{
	return known && test_bit(at >> HOSTED_READY_SHIFT, known);
}

bool hosted_parts_ready(unsigned long at, unsigned long length)
{
	const unsigned long *ready = hosted_host->memory_ready;
	unsigned long part = at >> HOSTED_READY_SHIFT;
	unsigned long last = (at + length - 1) >> HOSTED_READY_SHIFT;

	if (!ready)
		return true;
	for (; part <= last; part++) {
		/* The code may leave the compartment at any point here, and then reads the host's. */
		if (known && hosted_is_inside() && test_bit(part, known))
			continue;
		if (!test_bit(part, ready))
			return false;
		/* Written only where it changes: the processors share the line. */
		if (known && !test_bit(part, known))
			set_bit(part, known);
	}
	return true;
}

void hosted_parts_go(unsigned long at, unsigned long length)
{
	unsigned long part = DIV_ROUND_UP(at, 1UL << HOSTED_READY_SHIFT);
	unsigned long end = (at + length) >> HOSTED_READY_SHIFT;

	/* A part that goes only in pieces of its own stays ready. */
	if (known)
		for (; part < end; part++)
			clear_bit(part, known);
}

unsigned long hosted_memory_free(unsigned long at, unsigned long length)
{
	hosted_parts_go(at, length);
	return hosted_host->memory_free(at, length);
}

void hosted_memory_retire(unsigned long at, unsigned long length)
{
	hosted_parts_go(at, length);
	hosted_host->memory_retire(at, length);
}

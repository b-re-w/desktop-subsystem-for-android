// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_what_is_found_by_number_takes_little
 *
 * A node of what the kernel finds by number has 16 places. Sixteen pages that lie together, a larger
 * part of a file and one that is alone are found at each of their numbers and nowhere else. The computer's
 * memory is no more than 32 blocks for programs to see, and all of it is in them.
 */

#include <linux/init.h>
#include <linux/memory.h>
#include <linux/printk.h>
#include <linux/xarray.h>

#include <asm/host.h>

static const struct {
	unsigned long at;
	unsigned int order;
} entries[] __initconst = {
	{ 0, 4 }, { 32, 0 }, { 64, 6 }, { 1024, 9 }, { 4096, 3 }, { 1UL << 40, 0 },
};

static bool __init numbers_found(struct xarray *all, unsigned int stored)
{
	unsigned int which;

	for (which = 0; which < ARRAY_SIZE(entries); which++) {
		unsigned long at = entries[which].at, last = at + (1UL << entries[which].order) - 1;
		void *right = which < stored ? xa_mk_value(which + 1) : NULL;

		if (xa_load(all, at) != right || xa_load(all, last) != right ||
		    xa_load(all, at + (last - at) / 2) != right)
			return false;
	}
	return !xa_load(all, 16) && !xa_load(all, 33) && !xa_load(all, 128) && !xa_load(all, 1023) &&
	       !xa_load(all, 1536) && !xa_load(all, 4104) && !xa_load(all, (1UL << 40) + 1) && !xa_load(all, ULONG_MAX);
}

static int __init block_seen(struct memory_block *block, void *count)
{
	++*(unsigned int *)count;
	return 0;
}

static int __init numbers_test(void)
{
	unsigned long size = hosted_host->memory_size;
	unsigned int which, blocks = 0;
	DEFINE_XARRAY(all);
	bool found = true, right;

	for (which = 0; which < ARRAY_SIZE(entries); which++) {
		void *old = xa_store_range(&all, entries[which].at,
					   entries[which].at + (1UL << entries[which].order) - 1,
					   xa_mk_value(which + 1), GFP_KERNEL);

		found &= !xa_is_err(old) && numbers_found(&all, which + 1);
	}
	xa_destroy(&all);
	walk_memory_blocks(0, size, &blocks, block_seen);
	right = blocks && blocks <= 32 && blocks * memory_block_size_bytes() >= size;
	pr_info("hosted_numbers: %s: a node of %zu bytes has %lu places and its entries are %s; the memory is %u blocks of %lu MiB\n",
		found && right && XA_CHUNK_SIZE == 16 ? "PASSED" : "FAILED", sizeof(struct xa_node),
		XA_CHUNK_SIZE, found ? "found" : "not found", blocks, memory_block_size_bytes() >> 20);
	return 0;
}
late_initcall(numbers_test);

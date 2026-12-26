/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The table that says where a page of the guest is in the process's linear memory, for the
 * measurement of what looking it up costs. Translated code compares its small table first
 * (table_check.py writes that into it) and calls dsx_table_miss() when the page is not there.
 *
 * The guest here keeps its memory at the offsets elfconv gave it, so every page is found at its
 * own address. Only the time of the check is real.
 */
#include <stddef.h>
#include <stdint.h>

#define ENTRIES 1024
#define PAGES (256u << 8) /* elfconv gives its guest 256 MiB */

struct dsx_entry {
	uint64_t page;
	uint32_t offset;
	uint32_t unused;
} dsx_table[ENTRIES];

static uint32_t offsets[PAGES];

__attribute__((constructor)) static void fill(void)
{
	for (uint32_t i = 0; i < PAGES; i++)
		offsets[i] = i << 12;
	for (uint32_t i = 0; i < ENTRIES; i++)
		dsx_table[i].page = ~0ull;
}

__attribute__((noinline)) void dsx_table_miss(uint64_t address)
{
	uint64_t page = address >> 12;
	struct dsx_entry *entry = &dsx_table[page & (ENTRIES - 1)];

	if (page >= PAGES)
		__builtin_trap();
	entry->offset = offsets[page];
	entry->page = page;
}

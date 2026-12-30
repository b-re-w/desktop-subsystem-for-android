// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a mapping's permissions mean in the kernel's page entries, and memory that comes and
 * goes while the kernel runs.
 */

#include <linux/log2.h>
#include <linux/math.h>
#include <linux/memblock.h>
#include <linux/memory.h>
#include <linux/memory_hotplug.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/pgtable.h>
#include <linux/sizes.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/records.h>
#include <asm/sections.h>

/*
 * A private mapping never has the write bit until a write has made its own copy of the page;
 * a shared mapping has it at once.
 */
static const pgprot_t protection_map[16] = {
	[VM_NONE]					= PAGE_NONE,
	[VM_READ]					= PAGE_READONLY,
	[VM_WRITE]					= PAGE_READONLY,
	[VM_WRITE | VM_READ]				= PAGE_READONLY,
	[VM_EXEC]					= PAGE_READONLY_EXEC,
	[VM_EXEC | VM_READ]				= PAGE_READONLY_EXEC,
	[VM_EXEC | VM_WRITE]				= PAGE_READONLY_EXEC,
	[VM_EXEC | VM_WRITE | VM_READ]			= PAGE_READONLY_EXEC,
	[VM_SHARED]					= PAGE_NONE,
	[VM_SHARED | VM_READ]				= PAGE_READONLY,
	[VM_SHARED | VM_WRITE]				= PAGE_SHARED,
	[VM_SHARED | VM_WRITE | VM_READ]		= PAGE_SHARED,
	[VM_SHARED | VM_EXEC]				= PAGE_READONLY_EXEC,
	[VM_SHARED | VM_EXEC | VM_READ]			= PAGE_READONLY_EXEC,
	[VM_SHARED | VM_EXEC | VM_WRITE]		= PAGE_SHARED_EXEC,
	[VM_SHARED | VM_EXEC | VM_WRITE | VM_READ]	= PAGE_SHARED_EXEC,
};
DECLARE_VM_GET_PAGE_PROT

/*
 * The kernel sizes the tables it finds its files, connections and the like in by the memory it
 * has, once at its start, and holds them for good: a computer spends a small share of its own
 * memory on them. This kernel is told of all the memory the host's computer has and uses little
 * of it, so on a computer of 32 GiB they were 50 MiB that nobody else could have. They are as
 * long as on a computer of 2 GiB here, by the kernel's own rule (a bucket for each 2^scale
 * bytes), and none is longer than 512 KiB. That is 65536 buckets each for names and for files, of
 * which Android at rest has about 36000 and 25000, so most are found with one look as in a longer
 * table. A size that the command line names, or that the caller asks for, is kept.
 *
 * Two callers ask for one that goes by something else than what will be in the table, and those are
 * shorter here. A program finds as much in them with one look as long as no more than their length
 * is there, and more of it is only found more slowly:
 *
 *   the timers that programs make (timer_create)	512 for each processor, however few timers
 *   the ports that TCP sockets have			one for each place in the table of connections
 */
#define TABLES_FOR	SZ_2G
#define LONGEST_TABLE	SZ_512K

static const struct {
	const char *name;
	unsigned long entries;
} asked_for_less[] __initconst = {
	{ "posixtimers", 1024 },
	{ "TCP bind", 1024 },
};

unsigned long hosted_tables_size __initdata;

void *__real_alloc_large_system_hash(const char *name, unsigned long bucket, unsigned long entries,
				     int scale, int flags, unsigned int *shift,
				     unsigned int *mask, unsigned long low, unsigned long high);
void *__wrap_alloc_large_system_hash(const char *name, unsigned long bucket, unsigned long entries,
				     int scale, int flags, unsigned int *shift,
				     unsigned int *mask, unsigned long low, unsigned long high);
void *__init __wrap_alloc_large_system_hash(const char *name, unsigned long bucket,
					    unsigned long entries, int scale, int flags,
					    unsigned int *shift, unsigned int *mask,
					    unsigned long low, unsigned long high)
{
	unsigned int made_shift = 0;
	unsigned int at;
	void *table;

	for (at = 0; at < ARRAY_SIZE(asked_for_less); at++) {
		if (entries <= asked_for_less[at].entries || strcmp(name, asked_for_less[at].name))
			continue;
		entries = asked_for_less[at].entries;
		low = min(low, entries);
	}
	if (!entries && hosted_host->memory_size > TABLES_FOR)
		entries = clamp(TABLES_FOR >> scale, PAGE_SIZE / bucket, LONGEST_TABLE / bucket);
	table = __real_alloc_large_system_hash(name, bucket, entries, scale, flags,
					       shift ?: &made_shift, mask, low, high);
	hosted_tables_size += bucket << (shift ? *shift : made_shift);
	return table;
}

#ifdef CONFIG_MEMORY_HOTPLUG
/* No more than these are there at the start. */
#define MOST_BLOCKS	32

/*
 * What programs see of the memory in /sys/devices/system/memory: a device for each block of it, with
 * some fifteen files, about 4 KiB of the kernel's memory. A block is one section by itself, and a
 * computer of 32 GiB has 252 of those. So a block has as many sections as it takes to have few blocks.
 * Nothing here goes by them, as memory that comes later is no block: it is a device's.
 */
unsigned long memory_block_size_bytes(void)
{
	return max(1UL << SECTION_SIZE_BITS,
		   roundup_pow_of_two(DIV_ROUND_UP(hosted_host->memory_size, MOST_BLOCKS)));
}

/*
 * Memory that comes later is in the addresses that follow the kernel's own, where the host
 * shows a part of a file when it is asked to. So there is nothing to map here: the kernel only
 * gets its records of the pages, or lets go of them.
 */
int __ref arch_add_memory(int nid, u64 start, u64 size, struct mhp_params *params)
{
	return __add_pages(nid, PHYS_PFN(start), PHYS_PFN(size), params);
}

void __ref arch_remove_memory(u64 start, u64 size, struct vmem_altmap *altmap)
{
	__remove_pages(PHYS_PFN(start), PHYS_PFN(size), altmap);
}
#endif

#ifdef CONFIG_HOSTED_GRANULE_16K
extern char __hosted_init_text_end[];

/*
 * The code freed after the start runs from a part of the image of its own, which this host
 * never lets be written while it can be run. The host makes it the kernel's memory again first,
 * and only then is it freed with the rest. When the host cannot, it is kept: freeing it would
 * write where nothing may be written.
 */
void free_initmem(void)
{
	unsigned long text = __pa(__init_begin);
	unsigned long length = __hosted_init_text_end - __init_begin;

	if (!hosted_host->code_free(text, length)) {
		pr_warn("hosted: the code used to start is kept, as the host cannot make it writable\n");
		free_reserved_area(__hosted_init_text_end, __init_end, POISON_FREE_INITMEM,
				   "unused kernel data");
		return;
	}
	free_initmem_default(POISON_FREE_INITMEM);
}
#endif
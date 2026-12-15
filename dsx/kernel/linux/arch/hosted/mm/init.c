// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a mapping's permissions mean in the kernel's page entries, and memory that comes and
 * goes while the kernel runs.
 */

#include <linux/memory_hotplug.h>
#include <linux/mm.h>
#include <linux/pgtable.h>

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

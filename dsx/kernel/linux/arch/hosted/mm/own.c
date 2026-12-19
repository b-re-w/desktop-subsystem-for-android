// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The pages that live in the memory of the guest process that uses them.
 *
 * The host puts a page that one process alone uses into that process's own memory, so the host
 * computer counts it as that process's and has it back as soon as it is free. The kernel hands
 * out, maps and frees such a page as any other. It has to ask for the bytes before it touches
 * them itself, and these are all the ways it does: its copies from and to a process
 * (uaccess.c), the pages it takes hold of to read or write them later (flush_anon_page), and
 * copies of a whole page (copy_page), which a process that writes to a shared page gets.
 */

#include <linux/cacheflush.h>
#include <linux/compiler.h>
#include <linux/gfp.h>
#include <linux/highmem.h>
#include <linux/mm.h>
#include <linux/preempt.h>
#include <linux/sched.h>

#include <asm/host.h>
#include <asm/records.h>

/*
 * These read a process's pages in ways of their own: swap when it writes one out, and KSM when
 * it compares two.
 */
#if defined(CONFIG_SWAP) || defined(CONFIG_KSM)
#error "this does not ask for the bytes of a process's page yet"
#endif

/* The entry of the page at physical address `at`, NULL where the host has none. */
static struct hosted_owner *owner_of(unsigned long at)
{
	if (!hosted_host->page_owners || at >= hosted_host->memory_size)
		return NULL;
	return &hosted_host->page_owners[at >> PAGE_SHIFT];
}

/* A new page for a process. It reads as zeros, and takes no memory before it is used. */
static void clear_for_one(void *page)
{
	struct hosted_owner *owner = owner_of(__pa(page));

	if (owner)
		WRITE_ONCE(owner->space, HOSTED_PAGE_NEW);
	else
		clear_page(page);
}

/* Has the bytes of the page at `page` be in the kernel's memory, for good. */
void hosted_page_here(const void *page)
{
	struct hosted_owner *owner = owner_of(__pa(page));

	if (owner && READ_ONCE(owner->space))
		hosted_host->page_bring(__pa(page) & PAGE_MASK, current->thread.guest);
}

void flush_anon_page(struct vm_area_struct *vma, struct page *page, unsigned long address)
{
	hosted_page_here(page_to_virt(page));
}

/*
 * Has the records of the pages say they are newly allocated, as their pages may have been given
 * back to the host while they were free (records.c), and has the host make the pages ready before
 * the kernel touches them. The host would do it on the touch as well, but it reports that on the
 * stack the kernel is on, which has no room for it: what it writes there is larger than 10 KiB on
 * a processor with large registers.
 */
void arch_alloc_page(struct page *page, int order)
{
	const unsigned long *ready = hosted_host->memory_ready;
	unsigned long at = page_to_pfn(page) << PAGE_SHIFT;
	unsigned long length = PAGE_SIZE << order;
	unsigned long part;

	hosted_records_ready(page, order);
	if (!ready)
		return;
	/* What the allocation itself allocates, as it finds memory to free, is the kernel's. */
	if (in_task() && current->thread.leaves_page && !(current->flags & PF_MEMALLOC))
		return;
	for (part = at >> HOSTED_READY_SHIFT; part <= (at + length - 1) >> HOSTED_READY_SHIFT;
	     part++) {
		if (!test_bit(part, ready)) {
			hosted_host->memory_commit(at, length);
			return;
		}
	}
}

/*
 * A page for a process alone, which reads as zeros. The kernel does not touch it, so nothing is
 * made ready for it: its bytes will be in the process's own memory, and the host would count
 * them twice.
 */
struct folio *vma_alloc_zeroed_movable_folio(struct vm_area_struct *vma, unsigned long address)
{
	bool leaves = hosted_host->page_owners;
	struct folio *folio;

	current->thread.leaves_page = leaves;
	folio = vma_alloc_folio(GFP_HIGHUSER_MOVABLE | __GFP_CMA, 0, vma, address);
	current->thread.leaves_page = false;
	if (folio)
		clear_for_one(folio_address(folio));
	return folio;
}

void arch_free_page(struct page *page, int order)
{
	unsigned long at = page_to_pfn(page) << PAGE_SHIFT;
	struct hosted_owner *owner = owner_of(at);
	unsigned long number;

	if (!owner)
		return;
	for (number = 0; number < 1UL << order; number++) {
		if (READ_ONCE(owner[number].space)) {
			hosted_host->page_drop(at, 1UL << order);
			return;
		}
	}
}

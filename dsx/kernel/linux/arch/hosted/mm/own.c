// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The pages that live in the memory of the guest process that uses them.
 *
 * The host puts a page that one process alone uses into that process's own memory, so the host
 * computer counts it as that process's and has it back as soon as it is free. The kernel hands
 * out, maps and frees such a page as any other, and the bytes stay where they are when it can:
 * its copies from and to a process (uaccess.c) are done by the host in that process's memory,
 * and a copy that a process gets of a page it writes to (copy_user_highpage) is put there.
 * Where the kernel itself touches the bytes it has them brought into its memory first, and
 * they stay there: a page it takes hold of to read or write later (flush_anon_page). A copy of
 * a whole page that the kernel moves (copy_page) stays in the process's memory, and so does a
 * copy for a process that does not run (the child of a fork), which the host keeps for the
 * process until it starts when it has none yet. An atomic operation on a word of a process
 * (futexes) is done by the process's waiting thread, where the word is (uaccess.c).
 */

#include <linux/cacheflush.h>
#include <linux/compiler.h>
#include <linux/gfp.h>
#include <linux/highmem.h>
#include <linux/mm.h>
#include <linux/preempt.h>
#include <linux/sched.h>

#include <asm/host.h>
#include <asm/own.h>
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

bool hosted_page_elsewhere(const void *page)
{
	struct hosted_owner *owner = owner_of(__pa(page));

	return owner && READ_ONCE(owner->space);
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

/*
 * A process wrote to a page it shares, or one it may only read, and gets a copy of its own. The
 * host puts the copy into that process's memory, where the process's own pages are, so the
 * kernel does not touch it: it would count twice and stay in the kernel's memory after the
 * process is gone. A copy for another process than the one that runs (as when a process forks)
 * is the kernel's to make.
 */
void copy_user_highpage(struct page *to, struct page *from, unsigned long address,
			struct vm_area_struct *vma)
{
	unsigned long thread = current->thread.guest;
	unsigned long at = page_to_pfn(to) << PAGE_SHIFT;
	unsigned long space = vma->vm_mm->context.space;

	if (hosted_host->page_owners) {
		if (thread && vma->vm_mm == current->mm &&
		    hosted_host->page_copy(at, page_to_pfn(from) << PAGE_SHIFT, thread))
			return;
		if (vma->vm_mm != current->mm && space &&
		    hosted_host->page_copy_for(at, page_to_pfn(from) << PAGE_SHIFT, space))
			return;
	}
	hosted_copy_user_page(page_address(to), page_address(from));
}

/*
 * The kernel moves a page (to put free memory together, or pages into a larger one). A page that
 * is a process's own is copied in that process's memory, where the copy is the process's own
 * as well; the kernel only maps it.
 */
void hosted_copy_page(void *to, const void *from)
{
	if (hosted_host->page_owners && hosted_page_elsewhere(from) &&
	    hosted_host->page_copy(__pa(to), __pa(from), 0))
		return;
	hosted_page_here(from);
	memcpy(to, from, PAGE_SIZE);
}

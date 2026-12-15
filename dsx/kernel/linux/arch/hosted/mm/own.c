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
#include <linux/mm.h>
#include <linux/sched.h>

#include <asm/host.h>

/*
 * These read a process's pages in ways of their own: swap when it writes one out, KSM when it
 * compares two, and userfaultfd when it makes one of zeros for shared memory.
 */
#if defined(CONFIG_SWAP) || defined(CONFIG_KSM) || defined(CONFIG_USERFAULTFD)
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
void hosted_clear_user_page(void *page)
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

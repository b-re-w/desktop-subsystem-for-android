// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The kernel's own mappings (vmalloc, vmap, and the records of its pages), kept in step with
 * the host process.
 *
 * The kernel's code runs as code of the host process and reads an address it mapped
 * directly. So what the kernel's page tables say about the range the host gave for these
 * mappings is told to the host, which shows the same pages of the kernel's memory at the
 * same addresses: when a mapping was written (flush_cache_vmap), and when the kernel drops
 * what it remembers of mappings it took away (flush_tlb_kernel_range). Between taking a
 * mapping away and that, its pages stay readable, as they would behind a processor's
 * translation cache.
 */

#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/minmax.h>
#include <linux/panic.h>
#include <linux/pgtable.h>
#include <linux/spinlock.h>
#include <linux/vmalloc.h>

#include <asm/cacheflush.h>
#include <asm/host.h>
#include <asm/pgtable.h>
#include <asm/tlbflush.h>

/* Pages that follow one another in the range and are to be mapped together. */
struct span {
	unsigned long address;
	unsigned long pages;
	/* Where the pages are in the kernel's memory. */
	unsigned long at;
	unsigned int access;
};

static void span_end(struct span *span)
{
	if (!span->pages)
		return;
	if (!hosted_host->kernel_map(span->address, span->pages, span->at, span->access))
		panic("hosted: the host cannot map the kernel's pages at %lx", span->address);
	span->pages = 0;
}

static void span_page(struct span *span, unsigned long address, pte_t pte)
{
	unsigned int access = HOSTED_ACCESS_READ;
	unsigned long at = pte_pfn(pte) << PAGE_SHIFT;

	if (pte_write(pte))
		access |= HOSTED_ACCESS_WRITE;
	if (pte_exec(pte))
		access |= HOSTED_ACCESS_EXECUTE;
	if (span->pages && span->access == access &&
	    span->address + (span->pages << PAGE_SHIFT) == address &&
	    span->at + (span->pages << PAGE_SHIFT) == at) {
		span->pages++;
		return;
	}
	span_end(span);
	span->address = address;
	span->pages = 1;
	span->at = at;
	span->access = access;
}

/*
 * Held from reading that nothing is mapped at some addresses until the host shows nothing
 * there. The addresses the kernel names when it drops what it remembers go from the first to
 * the last it took away, and between them are some that another processor may be given and map
 * at that moment. Its pages would be hidden as soon as they are shown.
 *
 * So whoever mapped something takes the lock once before the host is told: every look at the
 * tables that found them empty has been acted on by then, and a later one finds the mapping.
 */
static DEFINE_RAW_SPINLOCK(hiding);

/* How many pages are looked at and hidden while the lock is held once. */
#define HIDE_PAGES	64UL

/* Has the host hide the pages from `address` to `end`, in one table, that are not mapped. */
static void hide(unsigned long address, unsigned long end, pte_t *ptep)
{
	while (address < end) {
		unsigned long stop = min(end, address + (HIDE_PAGES << PAGE_SHIFT));
		unsigned long pages = 0;
		unsigned long flags;

		raw_spin_lock_irqsave(&hiding, flags);
		for (; address < stop; address += PAGE_SIZE, ptep++) {
			if (!(pte_val(ptep_get(ptep)) & _PAGE_PRESENT)) {
				pages++;
				continue;
			}
			if (pages)
				hosted_host->kernel_unmap(address - (pages << PAGE_SHIFT), pages);
			pages = 0;
		}
		if (pages)
			hosted_host->kernel_unmap(address - (pages << PAGE_SHIFT), pages);
		raw_spin_unlock_irqrestore(&hiding, flags);
	}
}

/*
 * Tells the host of the kernel's mappings from `start` to `end`: the ones that are there
 * when `present`, the ones that are gone otherwise. The two are told at different moments
 * (see the top of this file), so each call leaves the other kind alone. The tables themselves
 * stay once they are made, so where there is none the host never showed anything.
 */
static void kernel_sync(unsigned long start, unsigned long end, bool present)
{
	struct span span = { 0 };
	unsigned long address = max(start & PAGE_MASK, hosted_vmemmap_start);
	unsigned long next;
	unsigned long flags;

	if (present) {
		raw_spin_lock_irqsave(&hiding, flags);
		raw_spin_unlock_irqrestore(&hiding, flags);
	}
	end = min(PAGE_ALIGN(end), VMALLOC_END);
	for (; address < end; address = next) {
		p4d_t *p4d = p4d_offset(pgd_offset_k(address), address);
		pud_t *pud;
		pmd_t *pmd;
		pte_t *ptep;

		next = pgd_addr_end(address, end);
		if (p4d_none(*p4d))
			continue;
		pud = pud_offset(p4d, address);
		next = pud_addr_end(address, end);
		if (pud_none(*pud))
			continue;
		pmd = pmd_offset(pud, address);
		next = pmd_addr_end(address, end);
		if (pmd_none(*pmd))
			continue;
		ptep = pte_offset_kernel(pmd, address);
		if (!present) {
			hide(address, next, ptep);
			continue;
		}
		for (; address < next; address += PAGE_SIZE, ptep++) {
			pte_t pte = ptep_get(ptep);

			if (pte_val(pte) & _PAGE_PRESENT)
				span_page(&span, address, pte);
			else
				span_end(&span);
		}
	}
	span_end(&span);
}

/*
 * Puts memory behind the records of some pages, from address `start` to `end`. Nothing flushes
 * after the tables are written here, so the host is told at once.
 */
int __meminit vmemmap_populate(unsigned long start, unsigned long end, int node,
			       struct vmem_altmap *altmap)
{
	int error = vmemmap_populate_basepages(start, end, node, altmap);

	if (!error)
		kernel_sync(start, end, true);
	return error;
}

/*
 * Takes away the memory behind the records of some pages. What populating these addresses did
 * not get to, when memory ran out, is not there.
 */
void __ref vmemmap_free(unsigned long start, unsigned long end, struct vmem_altmap *altmap)
{
	unsigned long address;
	struct page *page, *next;
	LIST_HEAD(gone);

	for (address = start; address < end; address += PAGE_SIZE) {
		page = vmalloc_to_page((void *)address);
		if (!page)
			continue;
		pte_clear(&init_mm, address, virt_to_kpte(address));
		list_add(&page->lru, &gone);
	}
	/* The host shows them no more before they are used for something else. */
	kernel_sync(start, end, false);
	list_for_each_entry_safe(page, next, &gone, lru)
		__free_page(page);
}

void flush_cache_vmap(unsigned long start, unsigned long end)
{
	kernel_sync(start, end, true);
}

void flush_tlb_kernel_range(unsigned long start, unsigned long end)
{
	kernel_sync(start, end, false);
}

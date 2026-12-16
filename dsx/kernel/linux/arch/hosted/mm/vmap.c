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
#include <linux/vmalloc.h>

#include <asm/cacheflush.h>
#include <asm/host.h>
#include <asm/pgtable.h>
#include <asm/tlbflush.h>

/* Pages that follow one another in the range and are to be mapped or unmapped together. */
struct span {
	unsigned long address;
	unsigned long pages;
	/* Where the pages are in the kernel's memory, when they are mapped. */
	unsigned long at;
	unsigned int access;
};

static void span_end(struct span *span)
{
	if (!span->pages)
		return;
	if (!span->access)
		hosted_host->kernel_unmap(span->address, span->pages);
	else if (!hosted_host->kernel_map(span->address, span->pages, span->at, span->access))
		panic("hosted: the host cannot map the kernel's pages at %lx", span->address);
	span->pages = 0;
}

static void span_absent(struct span *span, unsigned long address, unsigned long pages)
{
	if (span->pages && !span->access &&
	    span->address + (span->pages << PAGE_SHIFT) == address) {
		span->pages += pages;
		return;
	}
	span_end(span);
	span->address = address;
	span->pages = pages;
	span->access = 0;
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
 * Tells the host of the kernel's mappings from `start` to `end`: the ones that are there
 * when `present`, the ones that are gone otherwise. The two are told at different moments
 * (see the top of this file), so each call leaves the other kind alone.
 */
static void kernel_sync(unsigned long start, unsigned long end, bool present)
{
	struct span span = { 0 };
	unsigned long address = max(start & PAGE_MASK, hosted_vmemmap_start);
	unsigned long next;

	end = min(PAGE_ALIGN(end), VMALLOC_END);
	while (address < end) {
		p4d_t *p4d = p4d_offset(pgd_offset_k(address), address);

		next = pgd_addr_end(address, end);
		if (!p4d_none(*p4d)) {
			pud_t *pud = pud_offset(p4d, address);

			next = pud_addr_end(address, end);
			if (!pud_none(*pud)) {
				pmd_t *pmd = pmd_offset(pud, address);

				next = pmd_addr_end(address, end);
				if (!pmd_none(*pmd)) {
					pte_t *ptep = pte_offset_kernel(pmd, address);

					for (; address < next; address += PAGE_SIZE, ptep++) {
						pte_t pte = ptep_get(ptep);
						bool there = pte_val(pte) & _PAGE_PRESENT;

						if (there && present)
							span_page(&span, address, pte);
						else if (!there && !present)
							span_absent(&span, address, 1);
						else
							span_end(&span);
					}
					continue;
				}
			}
		}
		if (present)
			span_end(&span);
		else
			span_absent(&span, address, (next - address) >> PAGE_SHIFT);
		address = next;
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

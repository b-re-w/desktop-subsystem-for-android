// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Pages a guest process runs as code, on ARM64. An ARM64 processor fetches instructions apart
 * from what writes leave in its data cache, so a page the kernel or the host wrote (a file's page
 * read in, a page copied on a write, a debugger's breakpoint) is brought to the processors that
 * fetch it (code_written) before a process runs it, as ARM64's Linux does when it maps such a
 * page. A page is brought once: PG_arch_2 says it is, until the kernel writes it again
 * (flush_dcache_folio). What a process writes and runs itself, it brings itself, as on ARM64's
 * Linux.
 */

#include <linux/cacheflush.h>
#include <linux/export.h>
#include <linux/mm.h>
#include <linux/pagemap.h>

#include <asm/host.h>

static void bring(struct folio *folio)
{
	if (!test_and_set_bit(PG_arch_2, &folio->flags.f))
		hosted_host->code_written((unsigned long)folio_address(folio), folio_size(folio));
}

void hosted_code_mapped(struct vm_area_struct *vma, pte_t *ptep, unsigned int count)
{
	unsigned int at;

	if (!(vma->vm_flags & VM_EXEC))
		return;
	for (at = 0; at < count; at++) {
		pte_t pte = ptep_get(ptep + at);

		if (pte_present(pte) && pte_exec(pte) && !pte_special(pte) &&
		    pfn_valid(pte_pfn(pte)))
			bring(page_folio(pte_page(pte)));
	}
}

void hosted_code_mapped_pmd(struct vm_area_struct *vma, pmd_t *pmdp)
{
	pmd_t pmd = pmdp_get(pmdp);

	if ((vma->vm_flags & VM_EXEC) && pmd_present(pmd) && pfn_valid(pmd_pfn(pmd)))
		bring(page_folio(pmd_page(pmd)));
}

/* The kernel wrote the folio: it is brought again before it runs as code. */
void flush_dcache_folio(struct folio *folio)
{
	if (test_bit(PG_arch_2, &folio->flags.f))
		clear_bit(PG_arch_2, &folio->flags.f);
}
EXPORT_SYMBOL(flush_dcache_folio);

void flush_dcache_page(struct page *page)
{
	flush_dcache_folio(page_folio(page));
}
EXPORT_SYMBOL(flush_dcache_page);

/* A debugger wrote a process's page, which may be code it runs already. */
void hosted_code_copied(struct vm_area_struct *vma, struct page *page, void *to,
			unsigned long count)
{
	if (vma->vm_flags & VM_EXEC)
		hosted_host->code_written((unsigned long)to, count);
	else
		flush_dcache_page(page);
}

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CACHEFLUSH_H
#define _ASM_HOSTED_CACHEFLUSH_H

#include <linux/types.h>

/*
 * There is no cache to flush. The kernel calls flush_cache_vmap once it has written a new
 * mapping of its own into its page tables, which is when the host process has to learn of
 * it: no processor reads those tables.
 */
void flush_cache_vmap(unsigned long start, unsigned long end);
#define flush_cache_vmap flush_cache_vmap

/*
 * A debugger's reads and writes of another process's page. The page may be a host file's that
 * the host cannot read any more. These have no way to fail, so the kernel's log says that the
 * bytes are not there, and what is read is zeros.
 */
void hosted_copy_for_other(void *to, const void *from, unsigned long count, bool read);
#define copy_to_user_page(vma, page, address, to, from, count)		\
do {									\
	hosted_copy_for_other(to, from, count, false);			\
	hosted_code_copied(vma, page, to, count);			\
} while (0)
#define copy_from_user_page(vma, page, address, to, from, count)	\
	hosted_copy_for_other(to, from, count, true)

/*
 * The kernel took hold of a page of a process, to read or write it itself. Nothing is flushed:
 * the page comes into the kernel's memory if it is in the process's.
 */
struct vm_area_struct;
struct page;

/*
 * On ARM64 a page the kernel writes is brought to the processors that fetch instructions before
 * a process runs it (mm/code_arm64.c). An x86-64 processor sees every write in what it fetches.
 */
#ifdef CONFIG_HOSTED_ARM64
#define ARCH_IMPLEMENTS_FLUSH_DCACHE_PAGE 1
void flush_dcache_page(struct page *page);
/* The folio is marked once, not page by page as mm/util.c's own definition would. */
struct folio;
void flush_dcache_folio(struct folio *folio);
#define flush_dcache_folio flush_dcache_folio
void hosted_code_copied(struct vm_area_struct *vma, struct page *page, void *to,
			unsigned long count);
#else
static inline void hosted_code_copied(struct vm_area_struct *vma, struct page *page, void *to,
				      unsigned long count)
{
}
#endif

#define ARCH_HAS_FLUSH_ANON_PAGE
void flush_anon_page(struct vm_area_struct *vma, struct page *page, unsigned long address);

#include <asm-generic/cacheflush.h>

#endif

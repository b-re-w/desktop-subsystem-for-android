/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_MM_USES_H
#define _HOSTED_MM_USES_H

/* What a page of the kernel's memory is used for, for the census (census.c) and the log (resident.c). */

#include <linux/fs.h>
#include <linux/mm.h>
#include <linux/page-flags.h>
#include <linux/pagemap.h>

#include <asm/own.h>

enum use {
	USE_VMALLOC,
	USE_SLAB,
	USE_LARGE_KMALLOC,
	USE_TABLES,
	USE_ANONYMOUS,
	USE_ANONYMOUS_FORKED,
	USE_AWAY,
	USE_SHMEM,
	USE_BUFFERS,
	USE_FILES,
	USE_NOBODY,
	USE_RESERVED,
	USE_DRIVERS,
	USE_OTHER,
	/* From here on nothing keeps the page. */
	USE_FREE,
	USES,
};

/*
 * Of a page that is in no free block, under RCU. The records are read as they are. Nothing in them says that a
 * page is vmalloc's: it is USE_OTHER here, and never USE_VMALLOC.
 */
static inline enum use hosted_use(struct page *page)
{
	struct folio *folio = page_folio(page);
	struct address_space *mapping;

	if (PageReserved(page))
		return USE_RESERVED;
	if (folio_test_slab(folio))
		return USE_SLAB;
	if (folio_test_large_kmalloc(folio))
		return USE_LARGE_KMALLOC;
	if (PageTable(page))
		return USE_TABLES;
	if (!folio_ref_count(folio))
		return USE_NOBODY;
	if (hosted_page_elsewhere(page_address(page)))
		return USE_AWAY;
	if (folio_test_anon(folio))
		return folio_mapcount(folio) > 1 ? USE_ANONYMOUS_FORKED : USE_ANONYMOUS;
	/* Read once, and the inode with it: a file that goes meanwhile leaves its memory be. */
	mapping = folio_mapping(folio);
	if (mapping) {
		struct inode *host = READ_ONCE(mapping->host);

		if (folio_test_swapbacked(folio))
			return USE_SHMEM;
		return host && S_ISBLK(host->i_mode) ? USE_BUFFERS : USE_FILES;
	}
	return folio_mapped(folio) ? USE_DRIVERS : USE_OTHER;
}

#endif

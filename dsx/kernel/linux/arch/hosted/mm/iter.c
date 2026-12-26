// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A read of a file, or a message, copies a run of pages between the kernel's memory and a program's. The
 * kernel's own way does so a page at a time, as a page may have to be mapped into the kernel first. The
 * kernel sees all of its memory at once here, and the pages of one folio lie side by side in it, so
 * they go in one copy. That matters where the program's pages are in its own memory: the host is
 * asked once for a run of them (hold_run() in mm/uaccess.c), and that costs more than a page's bytes.
 *
 * The linker sends every caller here (--wrap in the Makefile).
 */

#include <linux/mm.h>
#include <linux/uio.h>

size_t __real_copy_page_to_iter(struct page *page, size_t offset, size_t bytes, struct iov_iter *i);
size_t __wrap_copy_page_to_iter(struct page *page, size_t offset, size_t bytes, struct iov_iter *i);
size_t __real_copy_page_from_iter(struct page *page, size_t offset, size_t bytes, struct iov_iter *i);
size_t __wrap_copy_page_from_iter(struct page *page, size_t offset, size_t bytes, struct iov_iter *i);

/* Whether the bytes are in more than one page, all of the folio of `page`. */
static bool in_folio(struct page *page, size_t offset, size_t bytes)
{
	struct folio *folio;
	size_t from;

	if (bytes <= PAGE_SIZE && offset <= PAGE_SIZE - bytes)
		return false;
	folio = page_folio(page);
	from = (folio_page_idx(folio, page) << PAGE_SHIFT) + offset;
	return from >= offset && from <= folio_size(folio) && bytes <= folio_size(folio) - from;
}

/* The kernel's own way does the rest, and says so when the caller asked for what is not there. */
size_t __wrap_copy_page_to_iter(struct page *page, size_t offset, size_t bytes, struct iov_iter *i)
{
	if (i->data_source || !in_folio(page, offset, bytes))
		return __real_copy_page_to_iter(page, offset, bytes, i);
	return _copy_to_iter(page_address(page) + offset, bytes, i);
}

size_t __wrap_copy_page_from_iter(struct page *page, size_t offset, size_t bytes, struct iov_iter *i)
{
	if (!i->data_source || !in_folio(page, offset, bytes))
		return __real_copy_page_from_iter(page, offset, bytes, i);
	return _copy_from_iter(page_address(page) + offset, bytes, i);
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What probes in programs need of the kernel on every processor: how the instruction a probe
 * takes the place of is read.
 */

#include <linux/dax.h>
#include <linux/err.h>
#include <linux/fs.h>
#include <linux/gfp.h>
#include <linux/kdebug.h>
#include <linux/mm.h>
#include <linux/pagemap.h>

/* asm/kdebug.h says what this is for. */
#undef read_mapping_page
struct page *hosted_read_file_page(struct address_space *mapping, pgoff_t index,
				   struct file *file)
{
	loff_t at = (loff_t)index << PAGE_SHIFT;
	struct page *page;
	ssize_t got;

	if (!dax_mapping(mapping))
		return read_mapping_page(mapping, index, file);
	if (!file)
		return ERR_PTR(-EIO);
	page = alloc_page(GFP_KERNEL | __GFP_ZERO);
	if (!page)
		return ERR_PTR(-ENOMEM);
	got = kernel_read(file, page_address(page), PAGE_SIZE, &at);
	if (got <= 0) {
		__free_page(page);
		return ERR_PTR(got ? got : -EIO);
	}
	return page;
}

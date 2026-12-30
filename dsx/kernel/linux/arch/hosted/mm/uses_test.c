// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_a_page_of_the_kernels_memory_is_told_by_its_use
 *
 * Pages made for a use that has a name are under that name when the host asks what the kernel's memory is.
 */

#include <linux/err.h>
#include <linux/file.h>
#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/printk.h>
#include <linux/shmem_fs.h>
#include <linux/sizes.h>
#include <linux/slab.h>

#include "uses.h"

static enum use __init use_now(struct page *page)
{
	enum use use;

	rcu_read_lock();
	use = hosted_use(page);
	rcu_read_unlock();
	return use;
}

static int __init uses_test(void)
{
	struct file *file = shmem_kernel_file_setup("hosted_uses", PAGE_SIZE, 0);
	struct page *shared = IS_ERR(file) ? NULL : shmem_read_mapping_page(file->f_mapping, 0);
	void *little = kmalloc(64, GFP_KERNEL), *much = kmalloc(SZ_64K, GFP_KERNEL);
	struct page *plain = alloc_page(GFP_KERNEL);
	bool right = little && much && plain && !IS_ERR_OR_NULL(shared) &&
		     use_now(virt_to_page(little)) == USE_SLAB &&
		     use_now(virt_to_page(much)) == USE_LARGE_KMALLOC &&
		     use_now(virt_to_page(much) + 1) == USE_LARGE_KMALLOC &&
		     use_now(plain) == USE_OTHER && use_now(shared) == USE_SHMEM &&
		     use_now(virt_to_page(uses_test)) == USE_RESERVED;

	if (!IS_ERR_OR_NULL(shared))
		put_page(shared);
	if (!IS_ERR(file))
		fput(file);
	if (plain)
		__free_page(plain);
	kfree(much);
	kfree(little);
	pr_info("hosted_uses: %s: pages are %s by what they are used for\n", right ? "PASSED" : "FAILED",
		right ? "told" : "not told");
	return 0;
}
late_initcall(uses_test);

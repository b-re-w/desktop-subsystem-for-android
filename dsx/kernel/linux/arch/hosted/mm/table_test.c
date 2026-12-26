// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_a_page_table_that_became_empty_goes_back_while_its_process_runs
 *
 * An address space has two page tables' worth of pages, and lets go of what is in one of them, as an
 * allocator of a program does with memory it does not need now. That table is freed at once, the
 * other stays and its pages hold what they did, and the pages of the first can be used again. The
 * freed table's memory goes to the host with the other small free blocks (small.c).
 */

#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/page-flags.h>
#include <linux/pgtable.h>
#include <linux/rcupdate.h>
#include <linux/sched/mm.h>
#include <linux/uaccess.h>

#include <asm/report.h>

#include "../../../mm/internal.h"

#define AT	(1UL << 32)

/* The table of `at`, or NULL. Nobody else has the address space. */
static struct page *__init table_at(struct mm_struct *mm, unsigned long at)
{
	pud_t *pud = pud_offset(p4d_offset(pgd_offset(mm, at), at), at);
	pmd_t pmd = pud_none(*pud) ? __pmd(0) : pmdp_get(pmd_offset(pud, at));

	return pmd_none(pmd) || pmd_leaf(pmd) ? NULL : pmd_page(pmd);
}

/* Whether the page is in a free block that the host has back. */
static bool __init host_has(struct page *page)
{
	unsigned long pfn = page_to_pfn(page);
	unsigned int order;

	for (order = 0; order < NR_PAGE_ORDERS; order++) {
		struct page *block = pfn_to_page(ALIGN_DOWN(pfn, 1UL << order));

		if (PageBuddy(block) && buddy_order(block) >= order)
			return PageReported(block);
	}
	return false;
}

static const char *__init tables(struct mm_struct *mm)
{
	struct page *first, *second;
	unsigned long at, before, word;

	if (vm_mmap(NULL, AT, 2 * PMD_SIZE, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT)
		return "no memory was mapped";
	/* Small pages, so that there are tables. */
	if (IS_ENABLED(CONFIG_TRANSPARENT_HUGEPAGE) &&
	    do_madvise(mm, AT, 2 * PMD_SIZE, MADV_NOHUGEPAGE))
		return "huge pages could not be turned off";
	for (at = AT; at < AT + 2 * PMD_SIZE; at += PAGE_SIZE)
		if (put_user(at, (unsigned long __user *)at))
			return "a page could not be written";
	first = table_at(mm, AT);
	second = table_at(mm, AT + PMD_SIZE);
	before = mm_pgtables_bytes(mm);
	if (!first || !second || first == second)
		return "there are not two tables";
	if (do_madvise(mm, AT, PMD_SIZE, MADV_DONTNEED))
		return "the pages were not let go of";
	if (table_at(mm, AT) || mm_pgtables_bytes(mm) != before - PAGE_SIZE)
		return "the empty table is there still";
	if (table_at(mm, AT + PMD_SIZE) != second)
		return "the other table went";
	/* Whoever still read it is done, and then it is free. */
	rcu_barrier();
	hosted_small_test();
	if (!host_has(first))
		return "the host does not have the table's memory back";
	for (at = AT + PMD_SIZE; at < AT + 2 * PMD_SIZE; at += PAGE_SIZE)
		if (get_user(word, (unsigned long __user *)at) || word != at)
			return "a page of the other table lost what it held";
	if (get_user(word, (unsigned long __user *)AT) || word)
		return "a page that was let go of does not read as zeros";
	if (put_user(AT, (unsigned long __user *)AT) ||
	    get_user(word, (unsigned long __user *)AT) || word != AT)
		return "a page that was let go of cannot be used again";
	return NULL;
}

static int __init table_test(void)
{
	struct mm_struct *mm = mm_alloc();
	const char *wrong = "no address space";

	if (mm) {
		kthread_use_mm(mm);
		wrong = tables(mm);
		kthread_unuse_mm(mm);
		mmput(mm);
	}
	pr_info("hosted_table: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "an empty page table went back while its process ran");
	return 0;
}
late_initcall_sync(table_test);

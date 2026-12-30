// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr4_moved_pages_come_back_with_one_touch
 *
 * A collector of garbage moves the pages of its heap away with mremap and reads them at the new
 * address. The first touch there attaches the pages around it too, as after a fork, and each page
 * holds what it did. A page that was not there is not made by it.
 *
 * A range that has tables of its own takes them along, with what they said of the old addresses taken out.
 */

#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/pgtable.h>
#include <linux/sched/mm.h>
#include <linux/sizes.h>
#include <linux/syscalls.h>
#include <linux/uaccess.h>

#include <asm/host.h>
#include <asm/tlbflush.h>

#define FROM	(1UL << 32)
#define TO	(FROM + SZ_1G)
#define LEN	(2UL * SZ_64K)
/* The page that nobody wrote. */
#define HOLE	(3 * PAGE_SIZE)

/* How many pages of the 64 KiB from `at` are in the tables and marked as used. */
static int __init used(struct mm_struct *mm, unsigned long at)
{
	unsigned long end = at + SZ_64K;
	int count = 0;

	for (; at < end; at += PAGE_SIZE)
		count += hosted_page_attached(mm, at, HOSTED_ACCESS_READ);
	return count;
}

static const char *__init moves(struct mm_struct *mm)
{
	const int all = SZ_64K / PAGE_SIZE;
	unsigned long at, word;

	if (vm_mmap(NULL, FROM, LEN, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != FROM)
		return "no memory was mapped";
	/* Small pages: a huge one has one entry for them all. */
	if (IS_ENABLED(CONFIG_TRANSPARENT_HUGEPAGE) &&
	    do_madvise(mm, FROM, LEN, MADV_NOHUGEPAGE))
		return "huge pages could not be turned off";
	for (at = 0; at < LEN; at += PAGE_SIZE)
		if (at != HOLE && put_user(at + 1, (unsigned long __user *)(FROM + at)))
			return "a page could not be written";
	if (used(mm, FROM) != all - 1 || used(mm, FROM + SZ_64K) != all)
		return "the pages that were written are not marked as used";
	if (sys_mremap(FROM, LEN, LEN, MREMAP_MAYMOVE | MREMAP_FIXED | MREMAP_DONTUNMAP, TO) != TO)
		return "the pages were not moved";
	if (used(mm, TO) || used(mm, TO + SZ_64K))
		return "pages count as attached where nothing touched them";
	if (hosted_user_fault(TO + PAGE_SIZE, HOSTED_ACCESS_READ, false))
		return "a moved page could not be touched";
	if (used(mm, TO) != all - 1)
		return "the pages around the touched one did not come with it";
	if (used(mm, TO + SZ_64K))
		return "pages further away came with it";
	for (at = 0; at < LEN; at += PAGE_SIZE)
		if (get_user(word, (unsigned long __user *)(TO + at)) ||
		    word != (at == HOLE ? 0 : at + 1))
			return "a page lost what it held";
	for (at = 0; at < LEN; at += PAGE_SIZE)
		if (get_user(word, (unsigned long __user *)(FROM + at)) || word)
			return "a page is at its old address still";
	return NULL;
}

/* The entry of the page at `at`, which is there, with every mark that it has. */
static pte_t *__init entry_at(struct mm_struct *mm, unsigned long at)
{
	pmd_t *pmd = pmd_off(mm, at);

	return pte_offset_kernel(pmd, at);
}

/* Moves `len` bytes, of which every 16th page was written, to the same place of another 1 GiB. */
static const char *__init tables_move(struct mm_struct *mm, unsigned long from, unsigned long len)
{
	unsigned long to = from + SZ_1G, step = 16 * PAGE_SIZE, at, word;
	pte_t *table, *entry;

	if (vm_mmap(NULL, from, len, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != from)
		return "no memory was mapped for tables";
	if (IS_ENABLED(CONFIG_TRANSPARENT_HUGEPAGE) && do_madvise(mm, from, len, MADV_NOHUGEPAGE))
		return "huge pages could not be turned off for tables";
	for (at = 0; at < len; at += step) {
		if (put_user(at + 1, (unsigned long __user *)(from + at)))
			return "a page of a table could not be written";
		/* As if the host had been told of it there. */
		entry = entry_at(mm, from + at);
		WRITE_ONCE(*entry, __pte(pte_val(*entry) | _PAGE_TOLD));
	}
	table = entry_at(mm, from);
	if (sys_mremap(from, len, len, MREMAP_MAYMOVE | MREMAP_FIXED | MREMAP_DONTUNMAP, to) != to)
		return "the tables were not moved";
	if (entry_at(mm, to) != table)
		return "the entries were moved one by one";
	for (at = 0; at < len; at += step)
		if (pte_val(*entry_at(mm, to + at)) & (_PAGE_TOLD | _PAGE_ACCESSED))
			return "a moved table says that the host has its pages at the new address";
	for (at = 0; at < len; at += step)
		if (get_user(word, (unsigned long __user *)(to + at)) || word != at + 1 ||
		    get_user(word, (unsigned long __user *)(from + at)) || word)
			return "a page of a moved table is not where it belongs";
	return NULL;
}

static int __init move_test(void)
{
	struct mm_struct *mm = mm_alloc();
	const char *wrong = "no address space";

	if (mm) {
		kthread_use_mm(mm);
		wrong = moves(mm);
		/* One table, and as many as a table of them has. */
		wrong = wrong ?: tables_move(mm, FROM + SZ_256M, PMD_SIZE);
		wrong = wrong ?: tables_move(mm, FROM + SZ_512M, PUD_SIZE);
		kthread_unuse_mm(mm);
		mmput(mm);
	}
	pr_info("hosted_move: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "moved pages came back with one touch");
	return 0;
}
late_initcall_sync(move_test);

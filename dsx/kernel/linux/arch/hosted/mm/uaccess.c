// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Access to a guest process's memory, through the pages the kernel's tables record for it.
 */

#include <linux/mm.h>
#include <linux/pgtable.h>
#include <linux/string.h>
#include <linux/uaccess.h>

#include <asm/host.h>

/*
 * Where in the kernel's own memory the page at `address` of the current process is, when the
 * tables hold it for what is about to be done with it: used already to read it, written
 * already to write it, as a guest process finds it attached. NULL sends the caller to
 * hosted_user_fault(), so the kernel's own use of a page is recorded as a process's is.
 * Nothing else of the kernel runs between this and the copy that follows it.
 */
static void *user_page(unsigned long address, bool write)
{
	struct mm_struct *mm = current->mm;
	p4d_t *p4d;
	pud_t *pud;
	pmd_t *pmd;
	pte_t pte;

	if (!mm)
		return NULL;
	p4d = p4d_offset(pgd_offset(mm, address), address);
	if (p4d_none(*p4d))
		return NULL;
	pud = pud_offset(p4d, address);
	if (pud_none(*pud))
		return NULL;
	pmd = pmd_offset(pud, address);
	if (pmd_none(*pmd))
		return NULL;
	pte = ptep_get(pte_offset_kernel(pmd, address));
	if (!(pte_val(pte) & _PAGE_PRESENT) || !pte_young(pte))
		return NULL;
	if (write && !(pte_write(pte) && pte_dirty(pte)))
		return NULL;
	if (!pfn_valid(pte_pfn(pte)))
		return NULL;
	return pfn_to_virt(pte_pfn(pte));
}

enum { FROM_USER, TO_USER, CLEAR_USER };

/* Returns how many bytes were not done. */
static unsigned long user_bytes(unsigned long address, void *kernel, unsigned long count,
				int what)
{
	bool write = what != FROM_USER;

	while (count) {
		unsigned long offset = offset_in_page(address);
		unsigned long now = min(count, PAGE_SIZE - offset);
		void *page = user_page(address, write);

		if (!page) {
			if (hosted_user_fault(address, write))
				break;
			continue;
		}
		if (what == FROM_USER)
			memcpy(kernel, page + offset, now);
		else if (what == TO_USER)
			memcpy(page + offset, kernel, now);
		else
			memset(page + offset, 0, now);
		address += now;
		kernel += now;
		count -= now;
	}
	return count;
}

unsigned long raw_copy_from_user(void *to, const void __user *from, unsigned long count)
{
	return user_bytes((unsigned long)from, to, count, FROM_USER);
}

unsigned long raw_copy_to_user(void __user *to, const void *from, unsigned long count)
{
	return user_bytes((unsigned long)to, (void *)from, count, TO_USER);
}

unsigned long __clear_user(void __user *to, unsigned long count)
{
	return user_bytes((unsigned long)to, NULL, count, CLEAR_USER);
}

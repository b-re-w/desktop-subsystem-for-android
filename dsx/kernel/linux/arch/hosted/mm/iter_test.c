// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr4_the_pages_of_a_folio_go_to_a_program_together
 *
 * What is copied between the pages of a folio and a program is what the kernel's own way copies a page at
 * a time: from any byte to any other, up to a page that the program does not have and no further, and
 * also when the caller may not wait for a page.
 */

#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/sched/mm.h>
#include <linux/uaccess.h>
#include <linux/uio.h>

#define AT	(1UL << 32)
#define ORDER	3
#define ROOM	(PAGE_SIZE << ORDER)

static u8 byte_of(size_t at)
{
	return at * 7 + (at >> PAGE_SHIFT);
}

/* The first of the program's `count` bytes from `from` that is not what `start` on is, or `count`. */
static size_t __init wrong_from(unsigned long from, size_t count, size_t start, u8 *page)
{
	size_t done, at;

	for (done = 0; done < count; done += PAGE_SIZE) {
		size_t now = min(count - done, PAGE_SIZE);

		if (copy_from_user(page, (void __user *)(from + done), now))
			return done;
		for (at = 0; at < now; at++)
			if (page[at] != byte_of(start + done + at))
				return done + at;
	}
	return count;
}

static const char *__init copies(struct folio *folio, struct folio *back, u8 *page)
{
	static const struct {
		size_t offset, bytes, to;
	} tried[] __initconst = {
		{ 0, ROOM, 0 }, { 5, ROOM - 5, 9 }, { PAGE_SIZE - 1, 2, 0 },
		{ PAGE_SIZE - 1, PAGE_SIZE + 2, 4090 }, { 3 * PAGE_SIZE, 4 * PAGE_SIZE + 1, 1 },
		{ 100, 200, 300 },
	};
	u8 *bytes = folio_address(folio);
	struct iov_iter iter;
	size_t at, done;

	if (vm_mmap(NULL, AT, 2 * ROOM, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT)
		return "no memory was mapped";
	for (at = 0; at < ROOM; at++)
		bytes[at] = byte_of(at);
	for (at = 0; at < ARRAY_SIZE(tried); at++) {
		size_t offset = tried[at].offset, count = tried[at].bytes;
		unsigned long to = AT + tried[at].to;

		iov_iter_ubuf(&iter, ITER_DEST, (void __user *)to, count);
		/* From the page that the bytes begin in, as a reader of a file may name it. */
		if (copy_page_to_iter(folio_page(folio, offset / PAGE_SIZE), offset % PAGE_SIZE, count,
				      &iter) != count || iov_iter_count(&iter))
			return "a copy to the program was cut short";
		if (wrong_from(to, count, offset, page) != count)
			return "a copy to the program brought other bytes";
		memset(folio_address(back), 0, ROOM);
		iov_iter_ubuf(&iter, ITER_SOURCE, (void __user *)to, count);
		if (copy_folio_from_iter(back, offset, count, &iter) != count)
			return "a copy from the program was cut short";
		if (memcmp(folio_address(back) + offset, bytes + offset, count))
			return "a copy from the program brought other bytes";
		memset(folio_address(back), 0, ROOM);
		iov_iter_ubuf(&iter, ITER_SOURCE, (void __user *)to, count);
		if (copy_folio_from_iter_atomic(back, offset, count, &iter) != count)
			return "a copy that may not wait was cut short";
		if (memcmp(folio_address(back) + offset, bytes + offset, count))
			return "a copy that may not wait brought other bytes";
	}
	/* The program has no page after the third. */
	if (vm_munmap(AT + 3 * PAGE_SIZE, PAGE_SIZE))
		return "a page was not unmapped";
	iov_iter_ubuf(&iter, ITER_DEST, (void __user *)(AT + 10), ROOM);
	done = copy_folio_to_iter(folio, 0, ROOM, &iter);
	if (done != 3 * PAGE_SIZE - 10 || iov_iter_count(&iter) != ROOM - done)
		return "a copy to a page that is not there did not end before it";
	iov_iter_ubuf(&iter, ITER_SOURCE, (void __user *)(AT + 10), ROOM);
	done = copy_folio_from_iter_atomic(back, 0, ROOM, &iter);
	if (done != 3 * PAGE_SIZE - 10)
		return "a copy from a page that is not there did not end before it";
	/* Nobody waits here, so a page that was not used yet is not copied to. */
	if (vm_mmap(NULL, AT + 2 * ROOM, ROOM, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT + 2 * ROOM)
		return "no more memory was mapped";
	iov_iter_ubuf(&iter, ITER_DEST, (void __user *)(AT + 2 * ROOM), ROOM);
	pagefault_disable();
	done = copy_folio_to_iter(folio, 0, ROOM, &iter);
	pagefault_enable();
	if (done)
		return "a page came to be while nobody may wait for one";
	return NULL;
}

static int __init iter_test(void)
{
	struct folio *folio = folio_alloc(GFP_KERNEL, ORDER), *back = folio_alloc(GFP_KERNEL, ORDER);
	u8 *page = (u8 *)__get_free_page(GFP_KERNEL);
	struct mm_struct *mm = mm_alloc();
	const char *wrong = "no memory";

	if (folio && back && page && mm) {
		kthread_use_mm(mm);
		wrong = copies(folio, back, page);
		kthread_unuse_mm(mm);
	}
	if (mm)
		mmput(mm);
	free_page((unsigned long)page);
	if (back)
		folio_put(back);
	if (folio)
		folio_put(folio);
	pr_info("hosted_folio: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "the pages of a folio went to a program and back");
	return 0;
}
late_initcall_sync(iter_test);

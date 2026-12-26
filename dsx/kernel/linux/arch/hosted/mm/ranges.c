// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * System calls by which a program says that it wants all pages of a range now: mmap() with
 * MAP_POPULATE, madvise() with MADV_POPULATE_READ or MADV_POPULATE_WRITE, mlock(), and what it gives a
 * userfaultfd to fill in.
 *
 * The kernel brings the pages one by one, and the host would hear of each by itself, with the lock of
 * its table held. Here the host is told of them after the last, in as few calls as they lie together
 * (struct hosted_run). Nothing is brought that the call did not name. Another thread that touches one
 * of them before that finds it in the tables, and the host is told of it for that thread.
 */

#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/sched.h>
#include <linux/uaccess.h>
#include <linux/userfaultfd.h>

#include <asm/processor.h>
#include <asm/syscall.h>
#include <asm/tlbflush.h>
#include <asm/unistd.h>

/* The range of a userfaultfd's call, which its argument begins with. */
static bool filled_in(unsigned int command, unsigned long argument, struct hosted_run *run)
{
	union {
		struct uffdio_range range;
		struct {
			__u64 to, from, count;
		} copy;
	} said = {};
	size_t bytes = command == UFFDIO_COPY ? sizeof(said.copy) : sizeof(said.range);
	u64 count;

	if (copy_from_user(&said, (void __user *)argument, bytes))
		return false;
	count = command == UFFDIO_COPY ? said.copy.count : said.range.len;
	/* The pages it copies from are none of the range, and may be far from it. */
	run->from = said.range.start;
	run->to = run->from + count;
	return count > PAGE_SIZE && run->to > run->from;
}

/* Whether the call wants the pages of a range, and which: `run` says so then. */
static bool names_range(long number, const unsigned long *arguments, struct hosted_run *run)
{
	unsigned long from = untagged_addr(arguments[0]), count = arguments[1];

	switch (number) {
	case __NR_mmap:
		if ((arguments[3] & (MAP_POPULATE | MAP_NONBLOCK)) != MAP_POPULATE)
			return false;
		/* Where it will be is not known yet, and the call brings no other pages. */
		run->to = ULONG_MAX;
		run->wanted = DIV_ROUND_UP(count, PAGE_SIZE);
		break;
	case __NR_madvise:
		if (arguments[2] != MADV_POPULATE_READ && arguments[2] != MADV_POPULATE_WRITE)
			return false;
		run->from = from;
		run->to = PAGE_ALIGN(from + count);
		if (arguments[2] == MADV_POPULATE_WRITE)
			run->wanted = DIV_ROUND_UP(count, PAGE_SIZE);
		break;
	case __NR_mlock2:
		if (arguments[2] & MLOCK_ONFAULT)
			return false;
		fallthrough;
	case __NR_mlock:
		run->from = from & PAGE_MASK;
		run->to = PAGE_ALIGN(from + count);
		run->wanted = (run->to - run->from) >> PAGE_SHIFT;
		break;
	case __NR_ioctl:
		if (arguments[1] != UFFDIO_COPY && arguments[1] != UFFDIO_ZEROPAGE)
			return false;
		return filled_in(arguments[1], arguments[2], run);
	default:
		return false;
	}
	return count > PAGE_SIZE && run->to > run->from;
}

long hosted_call_for_range(long number, const unsigned long *arguments)
{
	struct hosted_run run = { .mapped.start = ULONG_MAX };
	bool named = names_range(number, arguments, &run);
	long result;

	if (named)
		current->thread.run = &run;
	result = hosted_syscalls[number](arguments[0], arguments[1], arguments[2], arguments[3],
					 arguments[4], arguments[5]);
	if (named) {
		current->thread.run = NULL;
		hosted_run_end(current->mm, &run);
	}
	return result;
}

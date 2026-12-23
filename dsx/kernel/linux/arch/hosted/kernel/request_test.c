// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * fr49_a_device_request_finds_the_memory_its_argument_leads_to
 *
 * A request whose argument leads to a list, the list to its parts, and those to their data: one
 * page to read that nobody touched, and forty to write. What makes it stands for the host's
 * kernel: it uses only the memory that is there, and fails with EFAULT at the first that is not.
 * The request is to end well, with no more memory brought than twice what it uses, and the same
 * request with an address the process does not have is to fail.
 */

#include <linux/completion.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/ioctl.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/printk.h>
#include <linux/sched/mm.h>
#include <linux/uaccess.h>

#include <asm/pass.h>

struct argument {
	u64 list;
	u32 count;
	u32 result;
};

struct part {
	u64 data;
	u32 length;
	u32 write;
};

#define COMMAND		_IOWR('d', 0x7f, struct argument)
#define PARTS		2
#define WRITTEN		(40 * PAGE_SIZE)

/* Where the process has the request, what it leads to, and nothing. */
#define ARGUMENT	0x10000000UL
#define LIST		0x11000000UL
#define PART_AT(i)	(0x12000000UL + (i) * 0x1000000UL)
#define READ_AT		0x14000000UL
#define WRITE_AT	0x15000000UL
#define NOTHING_AT	0x20000000UL
/* The forty pages and what is behind them, for a request that brings too much: no huge page fits. */
#define BEHIND		(510 * PAGE_SIZE)

static unsigned int made;
static DECLARE_COMPLETION(tested);

static bool there(void *to, unsigned long from, unsigned long length)
{
	return !__copy_from_user_inatomic(to, (void __user *)from, length);
}

static long uses(const struct argument *argument)
{
	unsigned long at, now;
	struct part part;
	u32 i, word = 1;
	u64 where;

	for (i = 0; i < argument->count; i++) {
		if (!there(&where, argument->list + i * sizeof(where), sizeof(where)) ||
		    !there(&part, where, sizeof(part)))
			return -EFAULT;
		for (at = part.data; at < part.data + part.length; at += now) {
			now = PAGE_SIZE - offset_in_page(at);
			if (part.write ? __copy_to_user_inatomic((void __user *)at, &word,
								 sizeof(word)) :
					 !there(&word, at, sizeof(word)))
				return -EFAULT;
		}
	}
	return 0;
}

static long make(const void *of)
{
	unsigned long user = *(const unsigned long *)of;
	struct argument argument;
	long result = -EFAULT;

	made++;
	pagefault_disable();
	if (there(&argument, user, sizeof(argument)))
		result = uses(&argument);
	if (!result) {
		argument.result = 7;
		if (__copy_to_user_inatomic((void __user *)user, &argument, sizeof(argument)))
			result = -EFAULT;
	}
	pagefault_enable();
	return result;
}

static bool map(unsigned long at, unsigned long length)
{
	return vm_mmap(NULL, at, length, PROT_READ | PROT_WRITE,
		       MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) == at;
}

/* Writes the request, whose second part has its data at `data`. */
static bool written(unsigned long data)
{
	const struct argument argument = { .list = LIST, .count = PARTS };
	const struct part parts[PARTS] = {
		{ .data = READ_AT + 8, .length = 16 },
		{ .data = data, .length = WRITTEN, .write = 1 },
	};
	const u64 list[PARTS] = { PART_AT(0), PART_AT(1) };

	return !copy_to_user((void __user *)ARGUMENT, &argument, sizeof(argument)) &&
	       !copy_to_user((void __user *)LIST, list, sizeof(list)) &&
	       !copy_to_user((void __user *)PART_AT(0), &parts[0], sizeof(parts[0])) &&
	       !copy_to_user((void __user *)PART_AT(1), &parts[1], sizeof(parts[1]));
}

static int request_test(void *unused)
{
	unsigned long user = ARGUMENT, pages = 0;
	struct argument argument = {};
	long result = -ENOMEM, missing = 0;
	unsigned int times = 0;
	struct mm_struct *mm = mm_alloc();
	bool passed = false;

	if (!mm)
		goto out;
	kthread_use_mm(mm);
	if (map(ARGUMENT, PAGE_SIZE) && map(LIST, PAGE_SIZE) && map(PART_AT(0), PAGE_SIZE) &&
	    map(PART_AT(1), PAGE_SIZE) && map(READ_AT, PAGE_SIZE) && map(WRITE_AT, BEHIND) &&
	    written(WRITE_AT + 8)) {
		made = 0;
		result = hosted_request_make(make, &user, COMMAND, user);
		times = made;
		pages = get_mm_counter_sum(mm, MM_ANONPAGES);
		passed = !result && pages <= 2 * WRITTEN / PAGE_SIZE + 8 &&
			 !copy_from_user(&argument, (void __user *)user, sizeof(argument)) &&
			 argument.result == 7;
		missing = written(NOTHING_AT) ? hosted_request_make(make, &user, COMMAND, user) : 0;
	}
	kthread_unuse_mm(mm);
	mmput(mm);
out:
	pr_info("hosted_request: %s: a request whose memory was not there gave %ld when it was made %u times, with %lu pages, and one that names no memory gave %ld\n",
		passed && missing == -EFAULT ? "PASSED" : "FAILED", result, times, pages, missing);
	complete(&tested);
	return 0;
}

static int __init request_test_start(void)
{
	if (IS_ERR(kthread_run(request_test, NULL, "hosted_request")))
		pr_info("hosted_request: FAILED: no thread to test with\n");
	else
		wait_for_completion(&tested);
	return 0;
}
late_initcall(request_test_start);

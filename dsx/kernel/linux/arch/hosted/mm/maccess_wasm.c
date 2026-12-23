// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Reading and writing memory of the kernel that may not be there, in WebAssembly. A touch beyond
 * the end of memory ends the module and nothing can go on after it, so the address is looked at
 * first. All of memory up to its end is there.
 */

#include <linux/atomic.h>
#include <linux/errno.h>
#include <linux/mm.h>
#include <linux/string.h>
#include <linux/uaccess.h>

#include <asm/host.h>

static bool there(const void *from, unsigned long count)
{
	unsigned long at = (unsigned long)from - hosted_memory_base;
	unsigned long size = hosted_host->memory_size;

	/* The first page is nobody's: an address in it comes from a pointer that is NULL. */
	return at >= PAGE_SIZE && at <= size && count <= size - at;
}

int hosted_try_copy(void *to, const void *from, unsigned long count)
{
	if (!count)
		return 0;
	if (!there(to, count) || !there(from, count))
		return -EFAULT;
	memcpy(to, from, count);
	return 0;
}

int hosted_try_cmpxchg(u32 *word, u32 *old, u32 new)
{
	if (!there(word, sizeof(*word)))
		return -EFAULT;
	__atomic_compare_exchange_n(word, old, new, false, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
	return 0;
}

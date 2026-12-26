// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Reading and writing memory of the kernel that may not be there: a page of a host file whose disk is gone,
 * memory a device took away, an address that somebody only believes in.
 *
 * The kernel touches it itself (maccess_<cpu>.S), and the host has the processor go on when nothing was
 * there. A host that reports the touch on the task's stack may need more of it than there is
 * (memory_tries). It is asked to copy then, which costs a call for each.
 */

#include <linux/errno.h>
#include <linux/uaccess.h>

#include <asm/host.h>

/* maccess_<cpu>.S. */
int hosted_touch_copy(void *to, const void *from, unsigned long count);
int hosted_touch_cmpxchg(u32 *word, u32 *old, u32 new);

int hosted_try_copy(void *to, const void *from, unsigned long count)
{
	if (likely(!hosted_host->memory_tries))
		return hosted_touch_copy(to, from, count);
	return hosted_host->memory_try((unsigned long)to, (unsigned long)from, count) ? 0 : -EFAULT;
}

int hosted_try_cmpxchg(u32 *word, u32 *old, u32 new)
{
	u32 now;

	/* Once the host has read the word its page is in memory. */
	if (unlikely(hosted_host->memory_tries) && hosted_try_copy(&now, word, sizeof(now)))
		return -EFAULT;
	return hosted_touch_cmpxchg(word, old, new);
}

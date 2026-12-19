// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The system calls this architecture makes itself, as a guest process's programs expect them of
 * x86-64's and of ARM64's Linux alike.
 */

#include <linux/errno.h>
#include <linux/mm.h>
#include <linux/syscalls.h>

SYSCALL_DEFINE6(mmap, unsigned long, address, unsigned long, length, unsigned long, protection,
		unsigned long, flags, unsigned long, fd, off_t, offset)
{
	if (offset & ~PAGE_MASK)
		return -EINVAL;
	return ksys_mmap_pgoff(address, length, protection, flags, fd,
			       (unsigned long)offset >> PAGE_SHIFT);
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The system calls that are x86-64's own, as a guest process's programs expect them.
 */

#include <linux/errno.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/syscalls.h>
#include <linux/uaccess.h>

#include <asm/host.h>
#include <asm/prctl.h>
#include <asm/processor.h>

SYSCALL_DEFINE6(mmap, unsigned long, address, unsigned long, length, unsigned long, protection,
		unsigned long, flags, unsigned long, fd, off_t, offset)
{
	if (offset & ~PAGE_MASK)
		return -EINVAL;
	return ksys_mmap_pgoff(address, length, protection, flags, fd,
			       (unsigned long)offset >> PAGE_SHIFT);
}

SYSCALL_DEFINE2(arch_prctl, int, option, unsigned long, value)
{
	struct thread_struct *thread = &current->thread;

	switch (option) {
	case ARCH_SET_FS:
	case ARCH_SET_GS:
		if (value >= TASK_SIZE_MAX)
			return -EPERM;
		hosted_regs_change(current);
		if (option == ARCH_SET_FS)
			thread->fsbase = value;
		else
			thread->gsbase = value;
		return 0;
	case ARCH_GET_FS:
	case ARCH_GET_GS:
		hosted_regs_whole(current);
		return put_user(option == ARCH_GET_FS ? thread->fsbase : thread->gsbase,
				(unsigned long __user *)value);
	}
	return -EINVAL;
}

/* A guest process has no ports of the machine to ask for, as on x86-64 built without them. */
SYSCALL_DEFINE1(iopl, unsigned int, level)
{
	return -ENOSYS;
}

SYSCALL_DEFINE3(ioperm, unsigned long, from, unsigned long, count, int, on)
{
	return -ENOSYS;
}

SYSCALL_DEFINE0(rt_sigreturn)
{
	hosted_not_yet("rt_sigreturn");
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Access to a guest process's memory, through the pages the kernel's tables record for it.
 */

#include <linux/uaccess.h>

#include <asm/host.h>

unsigned long raw_copy_from_user(void *to, const void __user *from, unsigned long count)
{
	hosted_not_yet("raw_copy_from_user");
}

unsigned long raw_copy_to_user(void __user *to, const void *from, unsigned long count)
{
	hosted_not_yet("raw_copy_to_user");
}

unsigned long __clear_user(void __user *to, unsigned long count)
{
	hosted_not_yet("__clear_user");
}

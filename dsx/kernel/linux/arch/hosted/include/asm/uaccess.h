/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_UACCESS_H
#define _ASM_HOSTED_UACCESS_H

#include <linux/compiler.h>
#include <linux/types.h>

/*
 * A guest process's memory is not in the kernel's address space: it is in the process's
 * compartment. The kernel reaches it through the pages its own tables record for the
 * process, so every access to user memory is one of these two copies.
 */
unsigned long __must_check raw_copy_from_user(void *to, const void __user *from,
					      unsigned long count);
unsigned long __must_check raw_copy_to_user(void __user *to, const void *from,
					    unsigned long count);

#define __clear_user __clear_user
unsigned long __must_check __clear_user(void __user *to, unsigned long count);

#include <asm-generic/uaccess.h>

#endif

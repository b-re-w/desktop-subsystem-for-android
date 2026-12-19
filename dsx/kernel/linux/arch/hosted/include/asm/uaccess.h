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

/*
 * The current process used `address` in the way `access` says (HOSTED_ACCESS_*), and the page
 * was not there for that: have the kernel bring it, and attach it. 0 when it is there now;
 * -EFAULT when the process has no memory there, -EACCES when it may not use it so, -EIO when
 * what backs the memory could not give the page, -ENOMEM when the kernel had no memory for it.
 *
 * `own` says that the process's own code used it, not the kernel on its behalf. A wait for the
 * page then ends when the process has a signal to take, with 0 as if the page had come: the
 * code uses it once more after the signal's handler.
 */
int hosted_user_fault(unsigned long address, unsigned int access, bool own);

/* Whether the page at `address`, which the process has in its tables, can be read. */
bool hosted_page_readable(unsigned long address);

/* Copies memory of the kernel that may not be there: 0, or -EFAULT (mm/maccess_<cpu>.S). */
int hosted_try_copy(void *to, const void *from, unsigned long count);
/* Puts `new` in the word if it holds `*old`; what it held goes to `*old`. 0, or -EFAULT. */
int hosted_try_cmpxchg(u32 *word, u32 *old, u32 new);
extern const char hosted_try_begin[], hosted_try_end[], hosted_try_failed[];

/*
 * The kernel copies a page for a process that writes it with this. The page may be in the
 * memory of another process, or of this one (mm/own.c). It may be a host file's, which the host
 * reads from the disk then, and cannot when the disk is gone.
 */
static inline unsigned long __must_check copy_mc_to_kernel(void *to, const void *from,
							   size_t count)
{
	hosted_page_here(from);
	return hosted_try_copy(to, from, count) ? count : 0;
}
#define copy_mc_to_kernel copy_mc_to_kernel

/*
 * The kernel's own memory is not a process's: without these two, the kernel would look for
 * its own address in the current process's tables.
 */
#define __get_kernel_nofault(to, from, type, failed)			\
do {									\
	if (hosted_try_copy((to), (from), sizeof(type)))		\
		goto failed;						\
} while (0)

#define __put_kernel_nofault(to, from, type, failed)			\
do {									\
	if (hosted_try_copy((to), (from), sizeof(type)))		\
		goto failed;						\
} while (0)

#include <asm-generic/uaccess.h>

#endif

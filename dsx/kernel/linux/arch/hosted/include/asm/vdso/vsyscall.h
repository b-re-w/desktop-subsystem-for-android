/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_VSYSCALL_H
#define _ASM_HOSTED_VDSO_VSYSCALL_H

/* The pages of [vvar], for the linker script; vdso/vma.c checks it against VDSO_NR_PAGES. */
#define __VDSO_PAGES	4

#ifndef __ASSEMBLY__

#include <vdso/datapage.h>

/* The kernel's own writer and readers of the page serve here as they are. */
#include <asm-generic/vdso/vsyscall.h>

#endif /* __ASSEMBLY__ */

#endif

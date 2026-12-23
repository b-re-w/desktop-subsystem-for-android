/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_H
#define _ASM_HOSTED_VDSO_H

struct mm_struct;

/* How many bytes of a program's addresses [vvar] and [vdso] take together. */
unsigned long hosted_vdso_len(void);

/*
 * Puts [vvar] and right after it [vdso] into the program's memory: from `at`, where they then stay
 * for good, or anywhere free with `at` 0. 0, or a negative error number.
 */
int hosted_vdso_map(struct mm_struct *mm, unsigned long at);

/* ARM64: where a signal's handler returns to when its program named no way back. */
unsigned long hosted_vdso_sigreturn(struct mm_struct *mm);

#endif

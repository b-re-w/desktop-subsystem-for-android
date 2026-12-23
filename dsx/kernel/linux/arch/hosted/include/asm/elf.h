/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ELF_H
#define _ASM_HOSTED_ELF_H

/* What a guest process's programs are: ELF files of the host's processor. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/elf_arm64.h>
#else
#include <asm/elf_x86_64.h>
#endif

/*
 * The first address a program that names an interpreter may be at; the loader adds a number
 * chosen at random, and takes no other place when something is there already (mm/host.c).
 */
#define ELF_ET_DYN_BASE hosted_program_base()
unsigned long hosted_program_base(void);

/* The host's own pages are set aside in every program's memory map (mm/host.c). */
#define ARCH_HAS_SETUP_ADDITIONAL_PAGES 1
struct linux_binprm;
int arch_setup_additional_pages(struct linux_binprm *bprm, int uses_interp);

/*
 * On ARM64 a program's handler of a signal that names no way back returns through a page of
 * the kernel's, set aside in every program's memory map with the host's pages
 * (kernel/signal_arm64.c). x86-64 has no such way.
 */
struct mm_struct;
#ifdef CONFIG_HOSTED_ARM64
int hosted_sigpage_setup(struct mm_struct *mm);
#else
static inline int hosted_sigpage_setup(struct mm_struct *mm)
{
	return 0;
}
#endif

#endif

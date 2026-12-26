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

/*
 * A new program keeps the personality of the one that ran it, but does not have what it reads made
 * executable, as on x86-64 and on ARM64.
 */
#define SET_PERSONALITY(header)	(current->personality &= ~READ_IMPLIES_EXEC)

/* The host's own pages are set aside in every program's memory map (mm/host.c). */
#define ARCH_HAS_SETUP_ADDITIONAL_PAGES 1
struct linux_binprm;
int arch_setup_additional_pages(struct linux_binprm *bprm, int uses_interp);

/* Where the vDSO's ELF header is in the program's memory (vdso/vma.c), for its loader. */
#define VDSO_AUX_ENT	NEW_AUX_ENT(AT_SYSINFO_EHDR, (elf_addr_t)current->mm->context.vdso)
#ifndef CONFIG_HOSTED_ARM64
#define ARCH_DLINFO	VDSO_AUX_ENT
#endif

#endif

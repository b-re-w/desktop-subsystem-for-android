/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ELF_X86_64_H
#define _ASM_HOSTED_ELF_X86_64_H

#include <asm/ptrace.h>
#include <asm/user.h>

/* A guest process's programs are x86-64 ELF files. */
#define ELF_CLASS		ELFCLASS64
#define ELF_DATA		ELFDATA2LSB
#define ELF_ARCH		EM_X86_64

#define elf_check_arch(header)	((header)->e_machine == EM_X86_64)

#define ELF_EXEC_PAGESIZE	4096
#define ELF_ET_DYN_BASE		(TASK_SIZE / 3 * 2)

/*
 * How many pages below the top of the addresses a stack may begin: anywhere in 16 GiB, as for
 * any x86-64 process.
 */
#define STACK_RND_MASK		0x3fffffUL

#define ELF_HWCAP		0
#define ELF_PLATFORM		"x86_64"

typedef unsigned long elf_greg_t;

#define ELF_NGREG		27
typedef elf_greg_t elf_gregset_t[ELF_NGREG];

typedef struct user_i387_struct elf_fpregset_t;

#endif

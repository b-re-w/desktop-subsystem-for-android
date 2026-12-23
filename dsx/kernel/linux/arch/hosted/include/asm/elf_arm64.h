/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ELF_ARM64_H
#define _ASM_HOSTED_ELF_ARM64_H

#include <asm/ptrace.h>

/* A guest process's programs are ARM64 ELF files. */
#define ELF_CLASS		ELFCLASS64
#define ELF_DATA		ELFDATA2LSB
#define ELF_ARCH		EM_AARCH64
#define elf_check_arch(header)	((header)->e_machine == EM_AARCH64)

#define ELF_EXEC_PAGESIZE	4096
#define ELF_ET_DYN_BASE		(TASK_SIZE / 3 * 2)

/*
 * How many pages below the top of the addresses a stack may begin: anywhere in 1 GiB, as for
 * any ARM64 process with 4 KiB pages.
 */
#define STACK_RND_MASK		0x3ffffUL

/*
 * What the host's processor can do, as ARM64's Linux tells its programs (AT_HWCAP, AT_HWCAP2,
 * kernel/cpuinfo_arm64.c): the guest sees the host's own processor.
 */
extern unsigned long hosted_elf_hwcap;
extern unsigned long hosted_elf_hwcap2;
extern unsigned long hosted_elf_hwcap3;
#define ELF_HWCAP		hosted_elf_hwcap
#define ELF_HWCAP2		hosted_elf_hwcap2
#define ELF_HWCAP3		hosted_elf_hwcap3
#define ELF_PLATFORM		"aarch64"

typedef unsigned long elf_greg_t;
#define ELF_NGREG		(sizeof(struct user_pt_regs) / sizeof(elf_greg_t))
typedef elf_greg_t elf_gregset_t[ELF_NGREG];
typedef struct user_fpsimd_state elf_fpregset_t;

/*
 * A core dump holds what ptrace's register sets show of each thread (kernel/ptrace_arm64.c),
 * as on ARM64's Linux.
 */
#define CORE_DUMP_USE_REGSET
#define ELF_CORE_COPY_REGS(dest, regs)	\
	*(struct user_pt_regs *)&(dest) = (regs)->user_regs;

/*
 * Where the vDSO is (asm/elf.h), and the least stack a signal's handler needs (AT_MINSIGSTKSZ),
 * as ARM64's Linux tells its programs.
 */
extern unsigned long hosted_signal_minsigstksz;
#define ARCH_DLINFO							\
do {									\
	VDSO_AUX_ENT;							\
	if (hosted_signal_minsigstksz)					\
		NEW_AUX_ENT(AT_MINSIGSTKSZ, hosted_signal_minsigstksz);	\
	else								\
		NEW_AUX_ENT(AT_IGNORE, 0);				\
} while (0)

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SYSCALL_H
#define _ASM_HOSTED_SYSCALL_H

/* A guest process's system call as its registers hold it, as the host's processor has it. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/syscall_arm64.h>
#else
#include <asm/syscall_x86_64.h>
#endif

/* The kernel's function of each system call (kernel/syscall_table.c), and how many numbers there are. */
typedef long (*hosted_syscall_t)(unsigned long, unsigned long, unsigned long,
				 unsigned long, unsigned long, unsigned long);
extern const hosted_syscall_t hosted_syscalls[];
extern const unsigned long hosted_syscall_count;

/* Carries out one that may ask for all pages of a range at once (mm/ranges.c). */
long hosted_call_for_range(long number, const unsigned long *arguments);

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SYSCALL_H
#define _ASM_HOSTED_SYSCALL_H

/* A guest process's system call as its registers hold it, as the host's processor has it. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/syscall_arm64.h>
#else
#include <asm/syscall_x86_64.h>
#endif

/* How many system calls there are, or numbers for them (kernel/syscall_table.c). */
extern const unsigned long hosted_syscall_count;

#endif

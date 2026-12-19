/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SECCOMP_H
#define _ASM_HOSTED_SECCOMP_H

#include <asm/unistd.h>

/*
 * A filter sees a guest process's calls as the host processor's. With these the kernel remembers
 * for each number whether the filter always allows it, and runs the filter only for the others.
 */
#ifdef CONFIG_HOSTED_ARM64
#define SECCOMP_ARCH_NATIVE		AUDIT_ARCH_AARCH64
#define SECCOMP_ARCH_NATIVE_NAME	"aarch64"
#else
#define SECCOMP_ARCH_NATIVE		AUDIT_ARCH_X86_64
#define SECCOMP_ARCH_NATIVE_NAME	"x86_64"
#endif
#define SECCOMP_ARCH_NATIVE_NR		NR_syscalls

#include <asm-generic/seccomp.h>

#endif

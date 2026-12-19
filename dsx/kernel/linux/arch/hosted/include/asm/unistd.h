/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_UNISTD_H
#define _ASM_HOSTED_UNISTD_H

#include <uapi/asm/unistd.h>

#define NR_syscalls	__NR_syscalls

/*
 * The older calls that the processor's table still holds and the kernel builds only for an
 * architecture that asks: a guest process's programs find every call the processor's Linux has.
 */
#ifdef CONFIG_HOSTED_ARM64
#define __ARCH_WANT_NEW_STAT
#define __ARCH_WANT_SYS_CLONE
#else
#define __ARCH_WANT_NEW_STAT
#define __ARCH_WANT_SYS_ALARM
#define __ARCH_WANT_SYS_CLONE
#define __ARCH_WANT_SYS_FADVISE64
#define __ARCH_WANT_SYS_FORK
#define __ARCH_WANT_SYS_GETHOSTNAME
#define __ARCH_WANT_SYS_GETPGRP
#define __ARCH_WANT_SYS_PAUSE
#define __ARCH_WANT_SYS_TIME
#define __ARCH_WANT_SYS_UTIME
#define __ARCH_WANT_SYS_VFORK
#endif

#endif

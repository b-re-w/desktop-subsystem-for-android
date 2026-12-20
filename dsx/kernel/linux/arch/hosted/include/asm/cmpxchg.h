/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CMPXCHG_H
#define _ASM_HOSTED_CMPXCHG_H

/*
 * The kernel's processors are host threads, so an exchange has to be atomic between threads.
 * The compiler's own atomic operations are, for a value of up to eight bytes, with no call into
 * a library; how they are ordered is the host processor's.
 */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/cmpxchg_arm64.h>
#else
#include <asm/cmpxchg_x86_64.h>
#endif

#endif

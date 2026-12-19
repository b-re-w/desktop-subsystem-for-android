/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ATOMIC_H
#define _ASM_HOSTED_ATOMIC_H

#include <linux/compiler.h>
#include <linux/types.h>
#include <asm/cmpxchg.h>

#define ATOMIC64_INIT(i)	{ (i) }

/* Atomic counters by the compiler's atomic operations, as the host's processor orders them. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/atomic_arm64.h>
#else
#include <asm/atomic_x86_64.h>
#endif

#endif

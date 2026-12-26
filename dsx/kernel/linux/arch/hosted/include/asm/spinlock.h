/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SPINLOCK_H
#define _ASM_HOSTED_SPINLOCK_H

/* The generic ticket locks wait with cpu_relax(), which they do not include themselves. */
#include <asm/vdso/processor.h>
#ifdef CONFIG_HOSTED_LOCK_WAIT
#include <asm/lock_wait.h>
#else
#include <asm-generic/spinlock.h>
#endif

#endif

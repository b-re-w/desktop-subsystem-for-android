/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_BARRIER_ARM64_H
#define _ASM_HOSTED_BARRIER_ARM64_H

/*
 * ARM64 orders hardly any accesses on its own, so each barrier is an instruction. The kernel's
 * processors are threads of one host process, which share one domain of the caches (inner
 * shareable), and the kernel has no device of its own to order accesses to: a barrier of that
 * domain does for every one.
 */
#define mb()		asm volatile("dmb ish" : : : "memory")
#define rmb()		asm volatile("dmb ishld" : : : "memory")
#define wmb()		asm volatile("dmb ishst" : : : "memory")

#define __smp_mb()	mb()
#define __smp_rmb()	rmb()
#define __smp_wmb()	wmb()

/*
 * Taking a value (acquire) and handing one over (release) are the processor's own loads and
 * stores for them, which the compiler gives for every size the kernel uses them with.
 */
#define __smp_store_release(p, v)					\
do {									\
	__atomic_store_n((p), (v), __ATOMIC_RELEASE);			\
} while (0)

#define __smp_load_acquire(p)						\
({									\
	__unqual_scalar_typeof(*(p)) ___taken =				\
		__atomic_load_n((p), __ATOMIC_ACQUIRE);			\
	___taken;							\
})

#include <asm-generic/barrier.h>

#endif

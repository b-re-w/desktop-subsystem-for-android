/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CMPXCHG_ARM64_H
#define _ASM_HOSTED_CMPXCHG_ARM64_H

/*
 * On ARM64 the compiler's atomic operations are exclusive loads and stores, which order nothing
 * around them as fully as the kernel asks of an exchange. So these are the relaxed ones, and the
 * kernel's common code puts the barriers around them (smp_mb__before_atomic() and after) where
 * it needs an exchange ordered.
 */
#define arch_xchg_relaxed(ptr, new)						\
({										\
	__typeof__(*(ptr)) __new = (new);					\
	__atomic_exchange_n((ptr), __new, __ATOMIC_RELAXED);			\
})

#define arch_cmpxchg_relaxed(ptr, old, new)					\
({										\
	__typeof__(*(ptr)) __old = (old);					\
	__typeof__(*(ptr)) __new = (new);					\
	__atomic_compare_exchange_n((ptr), &__old, __new, 0,			\
				    __ATOMIC_RELAXED, __ATOMIC_RELAXED);	\
	__old;									\
})

#define arch_cmpxchg64_relaxed	arch_cmpxchg_relaxed
/* Only the calling processor touches the value: nothing needs ordering. */
#define arch_cmpxchg_local	arch_cmpxchg_relaxed
#define arch_cmpxchg64_local	arch_cmpxchg_relaxed

#endif

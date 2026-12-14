/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CMPXCHG_H
#define _ASM_HOSTED_CMPXCHG_H

/*
 * The kernel is x86-64 code and its processors are host threads, so an exchange has to be
 * atomic between threads. The compiler's own atomic operations are: for a value of up to
 * eight bytes they are one locked instruction, with no call into a library.
 */

#define arch_xchg(ptr, new)							\
({										\
	__typeof__(*(ptr)) __new = (new);					\
	__atomic_exchange_n((ptr), __new, __ATOMIC_SEQ_CST);			\
})

#define arch_cmpxchg(ptr, old, new)						\
({										\
	__typeof__(*(ptr)) __old = (old);					\
	__typeof__(*(ptr)) __new = (new);					\
	__atomic_compare_exchange_n((ptr), &__old, __new, 0,			\
				    __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);	\
	__old;									\
})

#define arch_cmpxchg64		arch_cmpxchg
#define arch_cmpxchg_local	arch_cmpxchg
#define arch_cmpxchg64_local	arch_cmpxchg
#define arch_sync_cmpxchg	arch_cmpxchg

#endif

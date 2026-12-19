/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CMPXCHG_X86_64_H
#define _ASM_HOSTED_CMPXCHG_X86_64_H

/*
 * On x86-64 the compiler's atomic operations are one locked instruction each, which orders
 * everything around it: each is the fully ordered exchange the kernel asks for.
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

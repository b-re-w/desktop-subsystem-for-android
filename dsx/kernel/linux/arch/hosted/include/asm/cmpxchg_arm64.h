/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CMPXCHG_ARM64_H
#define _ASM_HOSTED_CMPXCHG_ARM64_H

/*
 * On ARM64 the compiler's atomic operations are exclusive loads and stores, which order nothing
 * around them as fully as the kernel asks of an exchange. So these are the relaxed ones, and the
 * kernel's common code puts the barriers around them (smp_mb__before_atomic() and after) where
 * it needs an exchange ordered.
 *
 * The compiler's atomic operations take only an integer or a pointer, but the kernel exchanges
 * a value of any type of one, two, four or eight bytes (a union of flags, for one). So the
 * values go through an integer of their size, which is all the exclusive load and store see of
 * them anyway.
 */
#define __hosted_xchg_case(type, p, n, r)					\
	(*(type *)(r) = __atomic_exchange_n((type *)(p), *(type *)(n),		\
					    __ATOMIC_RELAXED))

#define arch_xchg_relaxed(ptr, new)						\
({										\
	__typeof__(ptr) __hosted_x_p = (ptr);					\
	union { __typeof__(*(ptr)) __val; char __c[1]; }			\
		__hosted_x_n = { .__val = (new) }, __hosted_x_r;		\
	compiletime_assert_atomic_type(*(ptr));					\
	switch (sizeof(*(ptr))) {						\
	case 1:									\
		__hosted_xchg_case(unsigned char, __hosted_x_p,		\
				   __hosted_x_n.__c, __hosted_x_r.__c);		\
		break;								\
	case 2:									\
		__hosted_xchg_case(unsigned short, __hosted_x_p,		\
				   __hosted_x_n.__c, __hosted_x_r.__c);		\
		break;								\
	case 4:									\
		__hosted_xchg_case(unsigned int, __hosted_x_p,			\
				   __hosted_x_n.__c, __hosted_x_r.__c);		\
		break;								\
	case 8:									\
		__hosted_xchg_case(unsigned long long, __hosted_x_p,		\
				   __hosted_x_n.__c, __hosted_x_r.__c);		\
		break;								\
	}									\
	__hosted_x_r.__val;							\
})

/*
 * The old value the caller expects is overwritten with the one found when they differ, so either
 * way it ends as the value the memory held before: what cmpxchg returns.
 */
#define __hosted_cmpxchg_case(type, p, o, n)					\
	__atomic_compare_exchange_n((type *)(p), (type *)(o), *(type *)(n), 0,	\
				    __ATOMIC_RELAXED, __ATOMIC_RELAXED)

#define arch_cmpxchg_relaxed(ptr, old, new)					\
({										\
	__typeof__(ptr) __hosted_c_p = (ptr);					\
	union { __typeof__(*(ptr)) __val; char __c[1]; }			\
		__hosted_c_o = { .__val = (old) },				\
		__hosted_c_n = { .__val = (new) };				\
	compiletime_assert_atomic_type(*(ptr));					\
	switch (sizeof(*(ptr))) {						\
	case 1:									\
		__hosted_cmpxchg_case(unsigned char, __hosted_c_p,		\
				      __hosted_c_o.__c, __hosted_c_n.__c);	\
		break;								\
	case 2:									\
		__hosted_cmpxchg_case(unsigned short, __hosted_c_p,		\
				      __hosted_c_o.__c, __hosted_c_n.__c);	\
		break;								\
	case 4:									\
		__hosted_cmpxchg_case(unsigned int, __hosted_c_p,		\
				      __hosted_c_o.__c, __hosted_c_n.__c);	\
		break;								\
	case 8:									\
		__hosted_cmpxchg_case(unsigned long long, __hosted_c_p,	\
				      __hosted_c_o.__c, __hosted_c_n.__c);	\
		break;								\
	}									\
	__hosted_c_o.__val;							\
})

#define arch_cmpxchg64_relaxed	arch_cmpxchg_relaxed
/* Only the calling processor touches the value: nothing needs ordering. */
#define arch_cmpxchg_local	arch_cmpxchg_relaxed
#define arch_cmpxchg64_local	arch_cmpxchg_relaxed

#endif

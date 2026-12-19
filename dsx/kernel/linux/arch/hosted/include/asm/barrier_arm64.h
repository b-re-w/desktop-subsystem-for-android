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
 * stores for them. The compiler's atomic loads and stores take only an integer or a pointer,
 * but the kernel takes and hands over a value of any type of one, two, four or eight bytes (a
 * union of flags, for one). So the value goes through an integer of its size, which is all the
 * processor's load or store sees of it anyway.
 */
#define __hosted_store_release_case(type, p, c)				\
	__atomic_store_n((type *)(p), *(type *)(c), __ATOMIC_RELEASE)

#define __smp_store_release(p, v)						\
do {										\
	typeof(p) __hosted_sr_p = (p);						\
	union { __unqual_scalar_typeof(*(p)) __val; char __c[1]; } __hosted_sr_u = \
		{ .__val = (__force __unqual_scalar_typeof(*(p))) (v) };	\
	compiletime_assert_atomic_type(*(p));					\
	switch (sizeof(*(p))) {							\
	case 1:									\
		__hosted_store_release_case(unsigned char, __hosted_sr_p,	\
					    __hosted_sr_u.__c);			\
		break;								\
	case 2:									\
		__hosted_store_release_case(unsigned short, __hosted_sr_p,	\
					    __hosted_sr_u.__c);			\
		break;								\
	case 4:									\
		__hosted_store_release_case(unsigned int, __hosted_sr_p,	\
					    __hosted_sr_u.__c);			\
		break;								\
	case 8:									\
		__hosted_store_release_case(unsigned long long, __hosted_sr_p,	\
					    __hosted_sr_u.__c);			\
		break;								\
	}									\
} while (0)

#define __hosted_load_acquire_case(type, p, c)					\
	(*(type *)(c) = __atomic_load_n((const type *)(p), __ATOMIC_ACQUIRE))

#define __smp_load_acquire(p)							\
({										\
	union { __unqual_scalar_typeof(*(p)) __val; char __c[1]; } __hosted_la_u; \
	typeof(p) __hosted_la_p = (p);						\
	compiletime_assert_atomic_type(*(p));					\
	switch (sizeof(*(p))) {							\
	case 1:									\
		__hosted_load_acquire_case(unsigned char, __hosted_la_p,	\
					   __hosted_la_u.__c);			\
		break;								\
	case 2:									\
		__hosted_load_acquire_case(unsigned short, __hosted_la_p,	\
					   __hosted_la_u.__c);			\
		break;								\
	case 4:									\
		__hosted_load_acquire_case(unsigned int, __hosted_la_p,		\
					   __hosted_la_u.__c);			\
		break;								\
	case 8:									\
		__hosted_load_acquire_case(unsigned long long, __hosted_la_p,	\
					   __hosted_la_u.__c);			\
		break;								\
	}									\
	(typeof(*(p)))__hosted_la_u.__val;					\
})

#include <asm-generic/barrier.h>

#endif

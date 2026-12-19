/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ATOMIC_ARM64_H
#define _ASM_HOSTED_ATOMIC_ARM64_H

/*
 * Atomic counters by the compiler's atomic operations: on ARM64, exclusive loads and stores that
 * order nothing around them (asm/cmpxchg_arm64.h). So only the relaxed operations are given, and
 * the kernel's common code makes the ordered ones from them with barriers.
 */

#define arch_atomic_read(v)		__atomic_load_n(&(v)->counter, __ATOMIC_RELAXED)
#define arch_atomic_set(v, i)		__atomic_store_n(&(v)->counter, (i), __ATOMIC_RELAXED)
#define arch_atomic64_read(v)		__atomic_load_n(&(v)->counter, __ATOMIC_RELAXED)
#define arch_atomic64_set(v, i)		__atomic_store_n(&(v)->counter, (i), __ATOMIC_RELAXED)

/* An operation that returns nothing orders nothing, on any processor. */
#define HOSTED_ATOMIC_OP(op, builtin)						\
static __always_inline void arch_atomic_##op(int i, atomic_t *v)		\
{										\
	builtin(&v->counter, i, __ATOMIC_RELAXED);				\
}										\
static __always_inline void arch_atomic64_##op(s64 i, atomic64_t *v)		\
{										\
	builtin(&v->counter, i, __ATOMIC_RELAXED);				\
}

/* One that returns the value, before or after, is relaxed here. */
#define HOSTED_ATOMIC_RETURN(op, builtin)					\
static __always_inline int arch_atomic_##op##_relaxed(int i, atomic_t *v)	\
{										\
	return builtin(&v->counter, i, __ATOMIC_RELAXED);			\
}										\
static __always_inline s64 arch_atomic64_##op##_relaxed(s64 i, atomic64_t *v)	\
{										\
	return builtin(&v->counter, i, __ATOMIC_RELAXED);			\
}

HOSTED_ATOMIC_OP(add, __atomic_fetch_add)
HOSTED_ATOMIC_OP(sub, __atomic_fetch_sub)
HOSTED_ATOMIC_OP(and, __atomic_fetch_and)
HOSTED_ATOMIC_OP(or, __atomic_fetch_or)
HOSTED_ATOMIC_OP(xor, __atomic_fetch_xor)
HOSTED_ATOMIC_RETURN(fetch_add, __atomic_fetch_add)
HOSTED_ATOMIC_RETURN(fetch_sub, __atomic_fetch_sub)
HOSTED_ATOMIC_RETURN(fetch_and, __atomic_fetch_and)
HOSTED_ATOMIC_RETURN(fetch_or, __atomic_fetch_or)
HOSTED_ATOMIC_RETURN(fetch_xor, __atomic_fetch_xor)
HOSTED_ATOMIC_RETURN(add_return, __atomic_add_fetch)
HOSTED_ATOMIC_RETURN(sub_return, __atomic_sub_fetch)

#undef HOSTED_ATOMIC_OP
#undef HOSTED_ATOMIC_RETURN

#define arch_atomic_add			arch_atomic_add
#define arch_atomic_sub			arch_atomic_sub
#define arch_atomic_and			arch_atomic_and
#define arch_atomic_or			arch_atomic_or
#define arch_atomic_xor			arch_atomic_xor
#define arch_atomic64_add		arch_atomic64_add
#define arch_atomic64_sub		arch_atomic64_sub
#define arch_atomic64_and		arch_atomic64_and
#define arch_atomic64_or		arch_atomic64_or
#define arch_atomic64_xor		arch_atomic64_xor
#define arch_atomic_fetch_add_relaxed	arch_atomic_fetch_add_relaxed
#define arch_atomic_fetch_sub_relaxed	arch_atomic_fetch_sub_relaxed
#define arch_atomic_fetch_and_relaxed	arch_atomic_fetch_and_relaxed
#define arch_atomic_fetch_or_relaxed	arch_atomic_fetch_or_relaxed
#define arch_atomic_fetch_xor_relaxed	arch_atomic_fetch_xor_relaxed
#define arch_atomic_add_return_relaxed	arch_atomic_add_return_relaxed
#define arch_atomic_sub_return_relaxed	arch_atomic_sub_return_relaxed
#define arch_atomic64_fetch_add_relaxed	arch_atomic64_fetch_add_relaxed
#define arch_atomic64_fetch_sub_relaxed	arch_atomic64_fetch_sub_relaxed
#define arch_atomic64_fetch_and_relaxed	arch_atomic64_fetch_and_relaxed
#define arch_atomic64_fetch_or_relaxed	arch_atomic64_fetch_or_relaxed
#define arch_atomic64_fetch_xor_relaxed	arch_atomic64_fetch_xor_relaxed
#define arch_atomic64_add_return_relaxed arch_atomic64_add_return_relaxed
#define arch_atomic64_sub_return_relaxed arch_atomic64_sub_return_relaxed

#define arch_atomic_xchg_relaxed(v, new)	arch_xchg_relaxed(&(v)->counter, (new))
#define arch_atomic_cmpxchg_relaxed(v, old, new) arch_cmpxchg_relaxed(&(v)->counter, (old), (new))
#define arch_atomic64_xchg_relaxed(v, new)	arch_xchg_relaxed(&(v)->counter, (new))
#define arch_atomic64_cmpxchg_relaxed(v, old, new) \
	arch_cmpxchg_relaxed(&(v)->counter, (old), (new))

#endif

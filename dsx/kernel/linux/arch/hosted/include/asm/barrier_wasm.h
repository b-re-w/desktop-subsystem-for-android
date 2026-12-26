/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_BARRIER_WASM_H
#define _ASM_HOSTED_BARRIER_WASM_H

/*
 * WebAssembly orders plain loads and stores of shared memory no more than ARM64 does, and has one
 * barrier for all of them (atomic.fence).
 */
#define mb()		__atomic_thread_fence(__ATOMIC_SEQ_CST)
#define rmb()		mb()
#define wmb()		mb()

#define __smp_mb()	mb()
#define __smp_rmb()	rmb()
#define __smp_wmb()	wmb()

/* Its atomic loads and stores are all sequentially consistent, which is more than is asked. */
#include <asm/barrier_values.h>

#include <asm-generic/barrier.h>

#endif

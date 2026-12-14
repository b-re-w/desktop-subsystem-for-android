/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_BARRIER_H
#define _ASM_HOSTED_BARRIER_H

/*
 * x86-64 keeps the order of loads and of stores, so only a store followed by a load needs
 * an instruction.
 */
#define mb()	asm volatile("mfence" : : : "memory")
#define rmb()	barrier()
#define wmb()	barrier()

#include <asm-generic/barrier.h>

#endif

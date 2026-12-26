/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_BARRIER_H
#define _ASM_HOSTED_BARRIER_H

/* The order of memory accesses between the kernel's processors, as the host's processor has it. */
#if defined(CONFIG_HOSTED_WASM) && !defined(BUILD_VDSO)
#include <asm/barrier_wasm.h>
#elif defined(CONFIG_HOSTED_ARM64)
#include <asm/barrier_arm64.h>
#else
#include <asm/barrier_x86_64.h>
#endif

#endif

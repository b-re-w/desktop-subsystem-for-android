/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * ARM64's, read where the kernel keeps it: a guest process's programs are built against it.
 * x86-64 has nothing of the kind.
 */
#if !defined(__aarch64__) && !defined(__wasm__)
#error "asm/sve_context.h is ARM64's alone"
#endif
#include "../../../../arm64/include/uapi/asm/sve_context.h"

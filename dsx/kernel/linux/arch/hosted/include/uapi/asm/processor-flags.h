/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * x86-64's, read where the kernel keeps it: a guest process's programs are built against it. An
 * ARM64 program has nothing of the kind.
 */
#if defined(__aarch64__) || defined(__wasm__)
#error "asm/processor-flags.h is x86-64's alone"
#endif
#include "../../../../x86/include/uapi/asm/processor-flags.h"

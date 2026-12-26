/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The host processor's, read where the kernel keeps it: x86-64's, or the common one ARM64
 * uses. A guest process's programs are built against it.
 */
#if defined(__aarch64__) || defined(__wasm__)
#include <asm-generic/siginfo.h>
#else
#include "../../../../x86/include/uapi/asm/siginfo.h"
#endif

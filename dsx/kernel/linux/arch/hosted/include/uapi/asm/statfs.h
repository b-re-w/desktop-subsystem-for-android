/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The host processor's, read where the kernel keeps it: ARM64's own, or the one x86-64 uses. A
 * guest process's programs are built against it.
 */
#if defined(__aarch64__) || defined(__wasm__)
#include "../../../../arm64/include/uapi/asm/statfs.h"
#else
#include <asm-generic/statfs.h>
#endif

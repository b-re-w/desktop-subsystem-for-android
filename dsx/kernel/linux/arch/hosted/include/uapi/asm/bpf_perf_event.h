/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The host processor's, read where the kernel keeps it: ARM64's own, or the one x86-64 uses. A
 * guest process's programs are built against it.
 */
#if defined(__aarch64__) || defined(__wasm__)
#include "../../../../arm64/include/uapi/asm/bpf_perf_event.h"
#else
#include <asm-generic/bpf_perf_event.h>
#endif

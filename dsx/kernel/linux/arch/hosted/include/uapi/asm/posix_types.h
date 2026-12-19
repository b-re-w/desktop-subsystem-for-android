/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The host processor's, read where the kernel keeps it: x86-64's, or ARM64's. A guest
 * process's programs are built against it.
 */
#ifdef __aarch64__
#include "../../../../arm64/include/uapi/asm/posix_types.h"
#else
#include "../../../../x86/include/uapi/asm/posix_types.h"
#endif

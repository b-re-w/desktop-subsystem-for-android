/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/* What a program sees of the kernel's types is the host processor's. */
#ifdef CONFIG_HOSTED_ARM64
#include <uapi/asm/posix_types.h>
#else
#include <asm/posix_types_64.h>
#endif

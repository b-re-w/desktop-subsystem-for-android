/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_COMPAT_H
#define _ASM_HOSTED_COMPAT_H

#include <asm-generic/compat.h>

/*
 * No program of 32 bits runs here. But an x86-64 program may ask for the personality of one
 * (PER_LINUX32), as `setarch i686` does, and uname then names the machine so on any x86-64.
 */
#ifndef CONFIG_HOSTED_ARM64
#define COMPAT_UTS_MACHINE	"i686\0\0"
#endif

#endif

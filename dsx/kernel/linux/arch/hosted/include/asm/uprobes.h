/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_UPROBES_H
#define _ASM_HOSTED_UPROBES_H

/*
 * A probe in a program: its instruction gives way to a breakpoint, and is run from another
 * place, or done by the kernel, when a thread has come to it. What a breakpoint and an
 * instruction are is the host processor's.
 */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/uprobes_arm64.h>
#else
#include <asm/uprobes_x86_64.h>
#endif

#endif

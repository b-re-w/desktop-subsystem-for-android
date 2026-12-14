/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CURRENT_H
#define _ASM_HOSTED_CURRENT_H

#ifndef __ASSEMBLY__

/*
 * The task this processor runs is the one whose kernel stack the processor is on: the last
 * word of the stack names it (copy_thread and hosted_start write it, asm/stack.h).
 */
#include <asm/stack.h>

#define current hosted_current()

#endif /* __ASSEMBLY__ */

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_EXEC_H
#define _ASM_HOSTED_EXEC_H

/* Where a new program's stack begins, a little below `sp`. */
unsigned long arch_align_stack(unsigned long sp);

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_CURRENT_H
#define _ASM_HOSTED_CURRENT_H

#ifndef __ASSEMBLY__

struct task_struct;

/*
 * The task this processor runs. With one processor it is one word. With more, each processor
 * is a host thread and the word becomes that thread's own.
 */
extern struct task_struct *hosted_current;

#define current hosted_current

#endif /* __ASSEMBLY__ */

#endif

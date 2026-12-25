/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PROGRAM_H
#define _ASM_HOSTED_PROGRAM_H

struct mm_struct;
struct task_struct;

/* The name a process goes by for the host, and what it says of its children (kernel/program.c). */
#ifdef CONFIG_HOSTED_PROGRAM_NAMES
/* `mm` is a new process's or a new program's, which `task` is to have. */
void hosted_program_begin(struct task_struct *task, struct mm_struct *mm);
void hosted_program_end(struct mm_struct *mm);
/* Has the host know which program the process of `mm` is of. It may sleep until the host does. */
void hosted_program_tell(struct mm_struct *mm);
/* The host knows more of them (HOSTED_IRQ_PROGRAM). */
void hosted_program_interrupt(void);
/* The name of the process of `mm`, and its length, which is 0 for one without. */
const char *hosted_program_name(const struct mm_struct *mm, unsigned long *length);
#else
static inline void hosted_program_begin(struct task_struct *task, struct mm_struct *mm)
{
}

static inline void hosted_program_end(struct mm_struct *mm)
{
}

static inline void hosted_program_tell(struct mm_struct *mm)
{
}

static inline void hosted_program_interrupt(void)
{
}

static inline const char *hosted_program_name(const struct mm_struct *mm, unsigned long *length)
{
	*length = 0;
	return "";
}
#endif

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_TOUCHED_H
#define _ASM_HOSTED_TOUCHED_H

/*
 * Which of the kernel's memory each process has the kernel touch (mm/touched.c), in a kernel made
 * to measure it (CONFIG_HOSTED_TOUCHED). In any other there is nothing of it.
 */

#include <linux/types.h>

struct mm_struct;
struct hosted_touched;

#ifdef CONFIG_HOSTED_TOUCHED

#define HOSTED_TOUCHED_VISIT_PAGES	256
#define HOSTED_TOUCHED_VISIT_RANGES	64

/* What one visit of a task to the kernel touched: each entry a number and the visit it is of. */
struct hosted_touched_visit {
	u64 pages[HOSTED_TOUCHED_VISIT_PAGES];
	u64 ranges[HOSTED_TOUCHED_VISIT_RANGES];
	u32 number;
	/* Nothing is counted: the task does the counter's own work. */
	bool hidden;
};

/* `mm` is a process's address space from now on. Without memory for it, it is not counted. */
void hosted_touched_begin(struct mm_struct *mm);
/* Nobody has `mm` any more. */
void hosted_touched_end(struct mm_struct *mm);
/* The current task's thread needs the kernel: a system call, a fault or an exception. */
void hosted_touched_visit(void);

#else

static inline void hosted_touched_begin(struct mm_struct *mm) { }
static inline void hosted_touched_end(struct mm_struct *mm) { }
static inline void hosted_touched_visit(void) { }

#endif

#endif

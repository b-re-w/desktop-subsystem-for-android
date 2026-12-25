/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_QUEUE_H
#define _ASM_HOSTED_QUEUE_H

/*
 * The queue of what a program's process is to change in its memory (mm->context.queue). The host's
 * part of the kernel's process writes it. Where the kernel's code runs in the program's compartment, it
 * writes the simplest change itself, without leaving (mm/queue_x86_64.c). Both do so under the same
 * lock, and the host has this very structure (dsx/memory/changes.rs).
 */

#include <linux/types.h>
#include <linux/spinlock_types.h>

struct hosted_change {
	unsigned long guest;
	unsigned long pages;
	unsigned long at;
	unsigned long flags;
};

struct hosted_queue {
	/* How many changes were queued since the queue was made, and how many of them are applied. */
	unsigned long written;
	unsigned long applied;
	/* Whoever queues has it, on both sides. */
	arch_spinlock_t turn;
	/* Whether a change that is queued here is behind every one before, and somebody reads it. */
	u32 open;
	/* How many changes there is room for. */
	unsigned long capacity;
	struct hosted_change changes[];
};

/* What a change is: pages that the process gets, as asm/host.h has the access. */
#define HOSTED_CHANGE_MAP	(1UL << 8)
/* They are the process's own, at this place of its own memory, in pages. */
#define HOSTED_CHANGE_OWN	(1UL << 10)
#define HOSTED_CHANGE_SLOT	32
/* What is there is not written any more. */
#define HOSTED_CHANGE_READ_ONLY	(1UL << 16)

struct mm_struct;

#if defined(CONFIG_HOSTED_X86_64) && defined(CONFIG_HOSTED_LOCK_WAIT)
/*
 * In the compartment of `mm`: has its process get the first of the `pages` new pages from `at` of the
 * kernel's memory at `guest`, and returns how many. The host is to be told of the others. None anywhere
 * else. With mm->context.lock held.
 */
unsigned long hosted_queue_own(struct mm_struct *mm, unsigned long guest, unsigned long pages,
			       unsigned long at, unsigned int access);
/*
 * In the compartment of `mm`: has its process write nothing in the `pages` pages from `guest` any more.
 * False when the host is to be told. With mm->context.lock held.
 */
bool hosted_queue_read_only(struct mm_struct *mm, unsigned long guest, unsigned long pages);
/* In the compartment of `mm`: whether its process has changes to apply that were queued so far. */
bool hosted_queue_waits(struct mm_struct *mm);
#else
static inline unsigned long hosted_queue_own(struct mm_struct *mm, unsigned long guest,
					     unsigned long pages, unsigned long at,
					     unsigned int access)
{
	return 0;
}
static inline bool hosted_queue_read_only(struct mm_struct *mm, unsigned long guest,
					  unsigned long pages)
{
	return false;
}
static inline bool hosted_queue_waits(struct mm_struct *mm)
{
	return false;
}
#endif

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_LINKS_H
#define _ASM_HOSTED_LINKS_H

/*
 * The pages of a program and its libraries that its linker writes addresses into (mm/links.c). The kernel copies
 * those that come next with the one that was written to, and none that is not written.
 */

struct mm_struct;
struct vm_area_struct;

#ifndef CONFIG_HOSTED_WASM
/*
 * The current thread wrote to the page at `address` of `vma`, its own page of a file, which it has now. With the lock
 * of the address space held for reading. In the program's compartment all that comes with the page goes to the process
 * at once, as the thread leaves for the page itself.
 */
void hosted_links_written(struct vm_area_struct *vma, unsigned long address);
/* What the program of `mm` had from `start` to `end` goes from its tables, or went. */
void hosted_links_gone(struct mm_struct *mm, unsigned long start, unsigned long end);
/* How many pages came so, in the log. */
void hosted_links_say(void);
/* The address space is over. */
void hosted_links_end(struct mm_struct *mm);
#else
static inline void hosted_links_written(struct vm_area_struct *vma, unsigned long address) { }
static inline void hosted_links_gone(struct mm_struct *mm, unsigned long start, unsigned long end) { }
static inline void hosted_links_say(void) { }
static inline void hosted_links_end(struct mm_struct *mm) { }
#endif

#endif

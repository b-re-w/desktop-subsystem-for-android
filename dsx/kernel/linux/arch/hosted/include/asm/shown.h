/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SHOWN_H
#define _ASM_HOSTED_SHOWN_H

#include <linux/pgtable.h>
#include <linux/types.h>

/*
 * The kernel's own mappings (vmalloc) as its code in the compartments finds them (mm/shown_x86_64.c).
 * On ARM64 the kernel's code does not run there yet.
 */
#ifdef CONFIG_HOSTED_X86_64
/* As the kernel begins, once memblock can be asked: 0, or -ENOMEM. */
int hosted_shown_start(void);
/* Shows what `pte` maps at `address`, or leaves it for the kernel's process alone. */
void hosted_shown_set(unsigned long address, pte_t pte);
/* Nothing is mapped at `address` any more. No two calls for one address at the same time. */
void hosted_shown_clear(unsigned long address);
/* Waits until no processor remembers what was cleared before this. */
void hosted_shown_flush(void);
/* What the compartments find at `address`: the place in the kernel's memory, or -1. */
long hosted_shown_at(unsigned long address);
#else
static inline int hosted_shown_start(void) { return 0; }
static inline void hosted_shown_set(unsigned long address, pte_t pte) { }
static inline void hosted_shown_clear(unsigned long address) { }
static inline void hosted_shown_flush(void) { }
#endif

#endif

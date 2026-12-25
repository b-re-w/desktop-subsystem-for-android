/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_READY_H
#define _ASM_HOSTED_READY_H

#include <linux/types.h>

/*
 * Whether the host has memory behind the parts of the kernel's memory that `length` bytes from byte
 * `at` are in (mm/ready.c). The caller has pages there that are the kernel's own and nobody else's, so
 * no part of them goes meanwhile. True where the host has all of it ready.
 */
bool hosted_parts_ready(unsigned long at, unsigned long length);

/* As the kernel begins, once memblock can be asked: 0, or -ENOMEM. */
int hosted_ready_start(void);

/*
 * The host's memory_free and memory_retire for the kernel's memory. Whoever gives memory back does it by
 * these, and calls hosted_parts_go() before anything else that has the host close whole parts.
 */
unsigned long hosted_memory_free(unsigned long at, unsigned long length);
void hosted_memory_retire(unsigned long at, unsigned long length);
void hosted_parts_go(unsigned long at, unsigned long length);

/* Whether the kernel's code in a compartment knows that the part of the page at `at` is ready. */
bool hosted_part_known(unsigned long at);

#endif

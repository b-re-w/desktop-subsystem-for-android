/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_INSIDE_H
#define _ASM_HOSTED_INSIDE_H

#include <linux/compiler.h>
#include <linux/types.h>

/*
 * The kernel's code may run in the compartment of the program it works for, in ring 0, on the same
 * stack as on the host's thread. The page tables it has there lead to the kernel's memory at the
 * addresses it has in the kernel's process. The program uses such addresses too, so its memory is not
 * at its own addresses then: address `u` of the program is at `hosted_inside_window + u`, by the
 * program's own tables, with the rights the program has.
 *
 * 0 while the kernel only runs in its own process.
 */
extern unsigned long hosted_inside_window;
/* Whether the processor refuses ring 0 a program's page unless it says that it means it (SMAP). */
extern bool hosted_inside_smap;

/* The addresses of a program that the window does not show: the way into the kernel is in their place. */
#define HOSTED_INSIDE_GAP	0x7f8000000000UL
#define HOSTED_INSIDE_GAP_END	0x7f8080000000UL

/*
 * Whether this code runs in the compartment of the current task's program, whose memory the window
 * shows. It may go on in the kernel's process at any touch of memory after this said so, and does not
 * come back before the call is over.
 *
 * On ARM64 the kernel does not run there yet.
 */
static inline bool hosted_is_inside(void)
{
#ifdef CONFIG_HOSTED_X86_64
	unsigned int ring;

	if (likely(!hosted_inside_window))
		return false;
	asm volatile("movl %%cs, %0" : "=r" (ring));
	return !(ring & 3);
#else
	return false;
#endif
}

/*
 * Where the code goes on that left the compartment at `at` and goes on in the kernel's process, with
 * the registers it had, or 0 when it goes on where it was. The program's memory is not there, nor are
 * the instructions that open and close it. Whatever it left for: a page that is not there, or another
 * reason (mm/direct.c).
 */
unsigned long hosted_user_fixup(unsigned long at);

#endif

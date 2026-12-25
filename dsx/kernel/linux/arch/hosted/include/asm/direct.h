/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_DIRECT_H
#define _ASM_HOSTED_DIRECT_H

#include <linux/types.h>

#include <asm/inside.h>

/*
 * The memory of the current task's program, used where it is by the kernel's code inside the program's
 * compartment (asm/inside.h). What cannot be done this way is left to the caller, who does it as code
 * outside does. Neither waits, and neither has the program's memory open longer than an instruction or
 * a run of bytes takes.
 */

/* Which way the bytes go: out of the program's memory, into it, or zeros into it. */
enum { FROM_USER, TO_USER, CLEAR_USER };

/* How many of the `count` bytes from `address` on were done, from the first. */
unsigned long hosted_direct_bytes(unsigned long address, void *kernel, unsigned long count, int what);

/*
 * Puts `new` in the word at `address` if it holds `*old`, in one step; what it held goes to `*old`.
 * False when nothing was done.
 */
bool hosted_direct_cmpxchg(unsigned long address, u32 *old, u32 new);

#ifdef CONFIG_HOSTED_X86_64
/* mm/direct_x86_64.S. The first two return how many bytes are left. */
unsigned long hosted_direct_copy(void *to, const void *from, unsigned long count, bool guarded);
unsigned long hosted_direct_clear(void *to, unsigned long count, bool guarded);
bool hosted_direct_word(u32 *word, u32 *old, u32 new, bool guarded);
/*
 * In a compartment: has the program's process wake processor `cpu`, which sleeps in the host, and goes on.
 * False, with nothing done, outside of one.
 */
bool hosted_ring(unsigned long cpu);

/* Instructions from `begin` up to `end`, and where to go on from any of them, each from its own place. */
struct hosted_direct_way {
	s32 begin, end, fixup;
};
extern const struct hosted_direct_way hosted_direct_ways[], hosted_direct_ways_end[];
#endif

/*
 * Whether the window shows all of the `count` bytes from `address`, for a program whose addresses end
 * at `end`. An address behind them would lead to the kernel's own.
 */
static inline bool hosted_direct_has(unsigned long address, unsigned long count, unsigned long end)
{
	if (address >= end || count > end - address)
		return false;
	return address + count <= HOSTED_INSIDE_GAP || address >= HOSTED_INSIDE_GAP_END;
}

#endif

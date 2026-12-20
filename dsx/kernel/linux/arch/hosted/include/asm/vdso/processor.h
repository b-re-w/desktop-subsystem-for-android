/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_PROCESSOR_H
#define _ASM_HOSTED_VDSO_PROCESSOR_H

#ifndef __ASSEMBLY__

/*
 * What a processor does while it waits for another: the processor's hint for a spinning loop. It
 * needs nothing else, so the headers that spin include it without the rest of
 * asm/processor.h.
 */
static inline void cpu_relax(void)
{
#ifdef CONFIG_HOSTED_ARM64
	asm volatile("yield" : : : "memory");
#else
	__builtin_ia32_pause();
#endif
}

#endif /* __ASSEMBLY__ */

#endif

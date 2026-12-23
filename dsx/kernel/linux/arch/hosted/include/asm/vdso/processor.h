/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_PROCESSOR_H
#define _ASM_HOSTED_VDSO_PROCESSOR_H

#ifndef __ASSEMBLY__

/*
 * What a processor does while it waits for another: the processor's hint for a spinning loop. It
 * needs nothing else, so the headers that spin include it without the rest of
 * asm/processor.h.
 */
#ifdef CONFIG_HOSTED_WASM
/*
 * WebAssembly has no hint for it, and no interrupt can break a loop off: a processor that waits
 * takes the interrupts that wait for it here (kernel/switch_wasm.c).
 */
void hosted_relax(void);
#endif

static inline void cpu_relax(void)
{
#if defined(CONFIG_HOSTED_WASM)
	hosted_relax();
#elif defined(CONFIG_HOSTED_ARM64)
	asm volatile("yield" : : : "memory");
#else
	__builtin_ia32_pause();
#endif
}

#endif /* __ASSEMBLY__ */

#endif

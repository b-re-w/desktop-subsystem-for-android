/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_COMPILER_WASM_H
#define _ASM_HOSTED_COMPILER_WASM_H

/* The vDSO is a program's, and so ARM64's code (vdso/Makefile). */
#ifdef __wasm__

/*
 * What C code asks of a processor and WebAssembly does not have. This is included before every
 * file of the kernel (the Makefile).
 *
 * WebAssembly keeps where a function returns to where no code can read it, and an address inside
 * a function does not exist. The kernel uses both only to say where something happened, so both
 * are 0 here: "unknown".
 */
#ifndef __ASSEMBLY__
#define __builtin_return_address(level)	((void *)0)
#endif

/*
 * No module is ever loaded, so no symbol is exported. The list of them is written in an
 * assembler's words that WebAssembly's does not know.
 */
#define __DISABLE_EXPORTS

#endif /* __wasm__ */

#endif

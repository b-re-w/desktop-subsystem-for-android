/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The vDSO as the kernel carries it, in pages of its data: that part of the kernel is copied into
 * its memory, whose pages the host can show to every process. The rest of the last page is
 * empty, so nothing else of the kernel's is shown with it.
 */

#include <asm/page.h>

#ifdef CONFIG_HOSTED_WASM
	/* WebAssembly's assembler takes no flags of a section, and is told what each symbol is. */
	.section .data..page_aligned, "", @
	.type	hosted_vdso_start, @object
	.type	hosted_vdso_end, @object
	.size	hosted_vdso_start, hosted_vdso_end - hosted_vdso_start
	.size	hosted_vdso_end, 0
#else
	.section .data..page_aligned, "aw"
#endif
	.balign	PAGE_SIZE
	.globl	hosted_vdso_start
hosted_vdso_start:
	.incbin	"arch/hosted/vdso/vdso.so"
	.balign	PAGE_SIZE
	.globl	hosted_vdso_end
hosted_vdso_end:

#ifndef CONFIG_HOSTED_WASM
	.section .note.GNU-stack, "", %progbits
#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The vDSO's layout: one segment to read and run, right after the pages of [vvar], which its code
 * reaches relative to itself. It is a shared library that begins at address 0, with what a
 * program's loader and a debugger look in it for: its symbols and their version, its note and
 * its unwind tables.
 */

#include <asm/page.h>
#include <asm/vdso/vsyscall.h>
#include <vdso/datapage.h>

#ifdef CONFIG_HOSTED_ARM64
OUTPUT_FORMAT("elf64-littleaarch64")
OUTPUT_ARCH(aarch64)
#else
OUTPUT_FORMAT("elf64-x86-64")
OUTPUT_ARCH(i386:x86-64)
#endif

PHDRS {
	text PT_LOAD FLAGS(5) FILEHDR PHDRS;	/* read and run */
	dynamic PT_DYNAMIC FLAGS(4);
	note PT_NOTE FLAGS(4);
	unwind PT_GNU_EH_FRAME FLAGS(4);
}

SECTIONS {
	. = 0;
	VDSO_VVAR_SYMS

	. = SIZEOF_HEADERS;
	.hash : { *(.hash) } :text
	.gnu.hash : { *(.gnu.hash) } :text
	.dynsym : { *(.dynsym) } :text
	.dynstr : { *(.dynstr) } :text
	.gnu.version : { *(.gnu.version) } :text
	.gnu.version_d : { *(.gnu.version_d) } :text

	.dynamic : { *(.dynamic) } :text :dynamic
	.rodata : { *(.rodata .rodata.* .got .got.plt .plt) } :text
	.note : { *(.note.Linux .note.gnu.build-id) } :text :note
	.eh_frame_hdr : { *(.eh_frame_hdr) } :text :unwind
	.eh_frame : { KEEP(*(.eh_frame)) } :text

	. = ALIGN(16);
	.text : { *(.text .text.*) } :text

	/* Nothing here may be written: the pages are every program's. */
	/DISCARD/ : {
		*(.data .data.* .bss .bss.*)
		*(.discard .discard.* .modinfo .export_symbol)
		*(.note.GNU-stack .note.gnu.property .ARM.attributes)
	}

}

/* What a program finds in it: the names and the version of the processor's own Linux. */
VERSION {
#ifdef CONFIG_HOSTED_ARM64
	LINUX_2.6.39 {
	global:
		__kernel_rt_sigreturn;
		__kernel_gettimeofday;
		__kernel_clock_gettime;
		__kernel_clock_getres;
	local: *;
	};
#else
	LINUX_2.6 {
	global:
		clock_gettime;
		__vdso_clock_gettime;
		gettimeofday;
		__vdso_gettimeofday;
		getcpu;
		__vdso_getcpu;
		time;
		__vdso_time;
		clock_getres;
		__vdso_clock_getres;
	local: *;
	};
#endif
}

#ifdef CONFIG_HOSTED_ARM64
HOSTED_VDSO_sigreturn = __kernel_rt_sigreturn;
#endif

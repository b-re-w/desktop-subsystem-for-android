/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The first program of a test kernel: a static x86-64 program with no library, as a guest's
 * own programs are. It writes one line and ends with status 7. A kernel that runs it has
 * started a guest process, given it memory, taken its system calls and ended it, and says so
 * when it reports that its first program ended with that status. The line goes nowhere while
 * the kernel has no console device.
 */
	.text
	.globl	_start
_start:
	movl	$1, %eax		/* write */
	movl	$1, %edi
	leaq	line(%rip), %rsi
	movl	$(line_end - line), %edx
	syscall
	movl	$231, %eax		/* exit_group */
	movl	$7, %edi		/* a status no accident gives */
	syscall
	ud2

	.section .rodata
line:
	.ascii	"init: a guest program runs\n"
line_end:

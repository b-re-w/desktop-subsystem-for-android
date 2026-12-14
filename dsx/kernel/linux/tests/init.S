/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The first program of a test kernel: a static x86-64 program with no library, as a guest's
 * own programs are. It sends itself a signal, checks that the handler ran and that its own
 * registers came back whole from it, writes one line and ends with status 7. A kernel that
 * runs it has started a guest process, given it memory, taken its system calls, entered a
 * handler and returned from it, and ended the process, and says so when it reports that its
 * first program ended with that status. Any other status names the check that failed. The
 * line goes nowhere while the kernel has no console device.
 */
#define SIGUSR1		10
#define SA_SIGINFO	0x4
#define SA_RESTORER	0x04000000
#define VALUE		0x1122334455667788

	.text
	.globl	_start
_start:
	/* The handler, with the way back from it that x86-64 requires a program to name. */
	leaq	handler(%rip), %rax
	movq	%rax, action(%rip)
	movq	$(SA_SIGINFO | SA_RESTORER), action + 8(%rip)
	leaq	restorer(%rip), %rax
	movq	%rax, action + 16(%rip)
	movl	$13, %eax		/* rt_sigaction */
	movl	$SIGUSR1, %edi
	leaq	action(%rip), %rsi
	xorl	%edx, %edx
	movl	$8, %r10d
	syscall
	movl	$21, %ebx
	testq	%rax, %rax
	jnz	failed

	/* A value in a vector register and one in a register a call keeps. */
	movabsq	$VALUE, %rax
	movq	%rax, %xmm0
	movq	%rax, %r12

	movl	$39, %eax		/* getpid */
	syscall
	movl	%eax, %edi
	movl	$62, %eax		/* kill */
	movl	$SIGUSR1, %esi
	syscall
	/* The handler has run by now: the signal is taken before kill returns. */
	movl	$22, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$23, %ebx
	cmpl	$1, seen(%rip)
	jne	failed
	movabsq	$VALUE, %rcx
	movl	$24, %ebx
	movq	%xmm0, %rax
	cmpq	%rcx, %rax
	jne	failed
	movl	$25, %ebx
	cmpq	%rcx, %r12
	jne	failed

	movl	$1, %eax		/* write */
	movl	$1, %edi
	leaq	line(%rip), %rsi
	movl	$(line_end - line), %edx
	syscall
	movl	$7, %ebx		/* a status no accident gives */
failed:
	movl	$231, %eax		/* exit_group */
	movl	%ebx, %edi
	syscall
	ud2

/*
 * Entered with the signal, its siginfo and its context. It notes that it ran with the right
 * ones and spoils the registers the program checks: only the frame can bring them back.
 */
handler:
	cmpl	$SIGUSR1, %edi
	jne	1f
	cmpl	$SIGUSR1, (%rsi)	/* si_signo */
	jne	1f
	cmpq	$0, 168(%rdx)		/* the saved rip in the context */
	je	1f
	movl	$1, seen(%rip)
1:	pxor	%xmm0, %xmm0
	xorl	%r12d, %r12d
	ret

restorer:
	movl	$15, %eax		/* rt_sigreturn */
	syscall
	ud2

	.section .rodata
line:
	.ascii	"init: a guest program runs\n"
line_end:

	.bss
	.balign	8
seen:
	.long	0
	.balign	8
action:
	.skip	32

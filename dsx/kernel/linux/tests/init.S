/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The first program of a test kernel: a static x86-64 program with no library, as a guest's
 * own programs are. It takes signals in the five ways a program meets them, and checks each
 * time that the handler ran and that its own registers came back whole:
 *
 *   1. a signal it sends itself, taken on the way back from the call that sent it;
 *   2. a timer's signal that breaks off a call that waits, which then fails with EINTR;
 *   3. a timer's signal that arrives while its code runs and asks the kernel for nothing;
 *   4. a fault of its own code, handled on a stack for signals, with the handler reading
 *      what the fault was and sending the code on past it;
 *   5. a timer's signal that breaks off a call that waits, for a handler that asks for such
 *      calls to go on: the call is made again by the kernel and ends as if nothing came.
 *
 * Then it writes one line and ends with status 7. A kernel that runs it has started a guest
 * process, given it memory, taken its system calls, entered handlers and returned from them,
 * and ended the process, and says so when it reports that its first program ended with that
 * status. Any other status names the check that failed. The line goes to the console the
 * kernel opened for the program, which the host process shows.
 */
#define SIGUSR1		10
#define SIGSEGV		11
#define SIGALRM		14
#define SA_SIGINFO	0x4
#define SA_RESTORER	0x04000000
#define SA_ONSTACK	0x08000000
#define SA_RESTART	0x10000000
#define EINTR		4
#define VALUE		0x1122334455667788
/* An address the program has nothing at. */
#define NOWHERE		0x10000000
/* In a handler's context: the saved rip, the fault's error code, its number, its address. */
#define CONTEXT_RIP	168
#define CONTEXT_ERR	192
#define CONTEXT_TRAPNO	200
#define CONTEXT_CR2	216
/* A page fault, and the error code of a write by user code to a page that is not there. */
#define PAGE_FAULT	14
#define WRITE_BY_USER	6
#define ALTERNATE_SIZE	16384

	.text
	.globl	_start
_start:
	/* The handler, with the way back from it that x86-64 requires a program to name. */
	leaq	handler(%rip), %rax
	movq	%rax, action(%rip)
	movq	$(SA_SIGINFO | SA_RESTORER), action + 8(%rip)
	leaq	restorer(%rip), %rax
	movq	%rax, action + 16(%rip)
	movl	$SIGUSR1, %edi
	call	act
	movl	$21, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$SIGALRM, %edi
	call	act
	movl	$31, %ebx
	testq	%rax, %rax
	jnz	failed

	/* 1. A value in a vector register and one in a register a call keeps. */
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
	cmpl	$SIGUSR1, seen(%rip)
	jne	failed
	movl	$24, %ebx
	call	whole
	jne	failed

	/* 2. The timer fires while the program sleeps: the sleep ends early, with EINTR. */
	movl	$0, seen(%rip)
	movabsq	$VALUE, %rax
	movq	%rax, %xmm0
	movq	%rax, %r12
	call	timer
	movl	$32, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$35, %eax		/* nanosleep */
	leaq	long_sleep(%rip), %rdi
	xorl	%esi, %esi
	syscall
	movl	$33, %ebx
	cmpq	$-EINTR, %rax
	jne	failed
	movl	$34, %ebx
	cmpl	$SIGALRM, seen(%rip)
	jne	failed
	movl	$35, %ebx
	call	whole
	jne	failed

	/* 3. The timer fires while the code runs: only the handler ends this loop. */
	movl	$0, seen(%rip)
	movabsq	$VALUE, %rax
	movq	%rax, %xmm0
	movq	%rax, %r12
	call	timer
	movl	$41, %ebx
	testq	%rax, %rax
	jnz	failed
1:	pause
	cmpl	$SIGALRM, seen(%rip)
	jne	1b
	movl	$42, %ebx
	call	whole
	jne	failed

	/* 4. A write to nowhere, handled on a stack of its own. */
	leaq	alternate(%rip), %rax
	movq	%rax, stack(%rip)
	movq	$0, stack + 8(%rip)
	movq	$ALTERNATE_SIZE, stack + 16(%rip)
	movl	$131, %eax		/* sigaltstack */
	leaq	stack(%rip), %rdi
	xorl	%esi, %esi
	syscall
	movl	$51, %ebx
	testq	%rax, %rax
	jnz	failed
	leaq	fault_handler(%rip), %rax
	movq	%rax, action(%rip)
	movq	$(SA_SIGINFO | SA_RESTORER | SA_ONSTACK), action + 8(%rip)
	movl	$SIGSEGV, %edi
	call	act
	movl	$52, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$0, seen(%rip)
	movabsq	$VALUE, %rax
	movq	%rax, %xmm0
	movq	%rax, %r12
	movl	$NOWHERE, %ecx
fault_at:
	movq	%rax, (%rcx)
fault_after:
	movl	$53, %ebx
	cmpl	$SIGSEGV, seen(%rip)
	jne	failed
	movl	$54, %ebx
	call	whole
	jne	failed

	/*
	 * 5. The timer fires while the program waits to read a pipe nothing was written to.
	 * The handler writes the byte, and the read, made again, returns it: had the kernel
	 * not made the call again, the read would have failed with EINTR.
	 */
	movl	$293, %eax		/* pipe2 */
	leaq	pipe(%rip), %rdi
	xorl	%esi, %esi
	syscall
	movl	$61, %ebx
	testq	%rax, %rax
	jnz	failed
	leaq	pipe_handler(%rip), %rax
	movq	%rax, action(%rip)
	movq	$(SA_SIGINFO | SA_RESTORER | SA_RESTART), action + 8(%rip)
	movl	$SIGALRM, %edi
	call	act
	movl	$62, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$0, seen(%rip)
	movabsq	$VALUE, %rax
	movq	%rax, %xmm0
	movq	%rax, %r12
	call	timer
	movl	$63, %ebx
	testq	%rax, %rax
	jnz	failed
	xorl	%eax, %eax		/* read */
	movl	pipe(%rip), %edi
	leaq	byte(%rip), %rsi
	movl	$1, %edx
	syscall
	movl	$64, %ebx
	cmpq	$1, %rax
	jne	failed
	movl	$65, %ebx
	cmpb	$'x', byte(%rip)
	jne	failed
	movl	$66, %ebx
	cmpl	$SIGALRM, seen(%rip)
	jne	failed
	movl	$67, %ebx
	call	whole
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

/* Installs the action for the signal in edi. */
act:
	movl	$13, %eax		/* rt_sigaction */
	leaq	action(%rip), %rsi
	xorl	%edx, %edx
	movl	$8, %r10d
	syscall
	ret

/* Has SIGALRM sent once, a fiftieth of a second from now. */
timer:
	movl	$38, %eax		/* setitimer */
	xorl	%edi, %edi		/* ITIMER_REAL */
	leaq	soon(%rip), %rsi
	xorl	%edx, %edx
	syscall
	ret

/* Equal when the vector register and the kept register still hold the value. */
whole:
	movabsq	$VALUE, %rcx
	movq	%xmm0, %rax
	cmpq	%rcx, %rax
	jne	1f
	cmpq	%rcx, %r12
1:	ret

/*
 * Entered with the signal, its siginfo and its context. It notes which signal it ran for and
 * spoils the registers the program checks: only the frame can bring them back.
 */
handler:
	cmpl	%edi, (%rsi)		/* si_signo */
	jne	1f
	cmpq	$0, CONTEXT_RIP(%rdx)
	je	1f
	movl	%edi, seen(%rip)
1:	pxor	%xmm0, %xmm0
	xorl	%r12d, %r12d
	ret

/*
 * The handler of the fault. It notes the signal only when it runs on the stack for signals
 * and the frame says what happened: a write by user code to NOWHERE. Whatever it finds, it
 * sends the code on past the write, so that a wrong frame is a failed check and not a loop.
 */
fault_handler:
	leaq	fault_after(%rip), %rax
	movq	%rax, CONTEXT_RIP(%rdx)
	leaq	alternate(%rip), %rax
	cmpq	%rax, %rsp
	jb	1f
	addq	$ALTERNATE_SIZE, %rax
	cmpq	%rax, %rsp
	jae	1f
	cmpq	$NOWHERE, 16(%rsi)	/* si_addr */
	jne	1f
	cmpq	$NOWHERE, CONTEXT_CR2(%rdx)
	jne	1f
	cmpq	$PAGE_FAULT, CONTEXT_TRAPNO(%rdx)
	jne	1f
	cmpq	$WRITE_BY_USER, CONTEXT_ERR(%rdx)
	jne	1f
	movl	%edi, seen(%rip)
1:	pxor	%xmm0, %xmm0
	xorl	%r12d, %r12d
	ret

/*
 * The handler of the timer in the fifth case: it notes the signal as the first handler does,
 * then writes the byte the broken-off read waits for.
 */
pipe_handler:
	cmpl	%edi, (%rsi)		/* si_signo */
	jne	1f
	movl	%edi, seen(%rip)
1:	movl	$1, %eax		/* write */
	movl	pipe + 4(%rip), %edi
	leaq	letter(%rip), %rsi
	movl	$1, %edx
	syscall
	pxor	%xmm0, %xmm0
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
letter:
	.ascii	"x"
	.balign	8
/* An itimerval: no interval, and 20 ms until it fires. */
soon:
	.quad	0, 0, 0, 20000
/* A timespec far longer than the test may take. */
long_sleep:
	.quad	60, 0

	.bss
	.balign	8
seen:
	.long	0
	.balign	8
action:
	.skip	32
stack:
	.skip	24
/* The two ends of the pipe, to read and to write, and the byte read from it. */
pipe:
	.skip	8
byte:
	.skip	1
	.balign	16
alternate:
	.skip	ALTERNATE_SIZE

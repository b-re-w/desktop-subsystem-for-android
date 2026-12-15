/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The first program of a test kernel with Android's options: a static x86-64 program with no
 * library. It mounts binderfs and makes a child that becomes binder's context manager, as
 * Android's servicemanager is. The program calls the child ROUNDS times. Each message is
 * written by the kernel into pages of the other process, which that process only reads, so
 * every answer shows that the pages the kernel put there are the ones it sees. Then it hands
 * the child an open file, the end of a pipe that the child never had, and the child answers
 * with what it reads from it. It hands the child an object of its own, and the child calls that
 * object before it answers, so the program is called while it waits for its own call. It tells
 * the child a number without waiting for it, and asks for it later. Last it has the child end in the middle of a call and is told
 * that the one it called is dead.
 *
 * It writes how long a call and its answer took, and ends with status 7. Any other status
 * names the check that failed: 1 to 24 are the program's, 31 to 43 the child's.
 */
#define VALUE		0x1122334455667788
#define ROUNDS		5000
#define CHILD_STATUS	42
#define CLOCK_MONOTONIC	1
#define O_RDWR_CLOEXEC	0x80002
/* What each process maps of its binder device, which it may only read. */
#define MAP_SIZE	0x20000
#define PROT_READ	1
#define MAP_FLAGS	0x4002		/* MAP_PRIVATE, MAP_NORESERVE */

/* linux/android/binder.h */
#define WRITE_READ	0xc0306201	/* BINDER_WRITE_READ */
#define CONTEXT_MGR	0x4018620d	/* BINDER_SET_CONTEXT_MGR_EXT */
#define ACCEPTS_FDS	0x100		/* FLAT_BINDER_FLAG_ACCEPTS_FDS */
#define TYPE_BINDER	0x73622a85	/* BINDER_TYPE_BINDER */
#define TYPE_HANDLE	0x73682a85	/* BINDER_TYPE_HANDLE */
#define TYPE_FD		0x66642a85	/* BINDER_TYPE_FD */
#define ONE_WAY		1		/* TF_ONE_WAY */
/* What the program knows its object by: binder hands both back when the object is called. */
#define OBJECT		0x1000
#define COOKIE		0x2000
/* An object in a message: its size, and where a file's number is in it. */
#define OBJECT_SIZE	24
#define OBJECT_FD	8
#define OBJECT_HANDLE	8
#define VERSION		0xc0046209	/* BINDER_VERSION */
#define THIS_VERSION	8
#define BC_TRANSACTION	0x40406300
#define BC_REPLY	0x40406301
#define BC_FREE_BUFFER	0x40086303
#define BC_ENTER_LOOPER	0x630c
#define BR_TRANSACTION	0x80407202
#define BR_REPLY	0x80407203
#define BR_DEAD_REPLY	0x7205
/* What binder says of the references others hold to an object of this process: two words. */
#define BR_INCREFS	0x80107207
#define BR_DECREFS	0x8010720a
#define BR_COMPLETE	0x7206		/* BR_TRANSACTION_COMPLETE */
#define BR_NOOP		0x720c
/* In struct binder_transaction_data: the code, the sender, the data's size and place. */
#define TARGET_COOKIE	8
#define CODE		16
#define FLAGS		20
#define SENDER		24
#define DATA_SIZE	32
#define OBJECTS_SIZE	40
#define DATA_AT		48
#define OBJECTS_AT	56
/*
 * What the program asks of the child: an answer, its end, an answer from a file, the answer of
 * the object it hands over, to remember a number, or the one it remembers.
 */
#define ANSWER		1
#define END		2
#define GIVE		3
#define CALL_BACK	4
#define REMEMBER	5
#define RECALL		6

	.text
	.globl	_start
_start:
	movl	$83, %eax		/* mkdir */
	leaq	directory(%rip), %rdi
	movl	$0755, %esi
	syscall
	movl	$1, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$165, %eax		/* mount */
	leaq	binder_name(%rip), %rdi
	leaq	directory(%rip), %rsi
	leaq	binder_name(%rip), %rdx
	xorl	%r10d, %r10d
	xorl	%r8d, %r8d
	syscall
	movl	$2, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$22, %eax		/* pipe */
	leaq	ready(%rip), %rdi
	syscall
	movl	$3, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$57, %eax		/* fork */
	syscall
	testq	%rax, %rax
	jz	manager
	movl	$4, %ebx
	js	failed
	movq	%rax, %r14
	/* With its own writing end closed, the pipe ends when the child does. */
	movl	$3, %eax		/* close */
	movl	ready + 4(%rip), %edi
	syscall
	xorl	%eax, %eax		/* read */
	movl	ready(%rip), %edi
	leaq	byte(%rip), %rsi
	movl	$1, %edx
	syscall
	movl	$5, %ebx
	cmpq	$1, %rax
	jne	blame

	call	open_binder
	movl	$6, %ebx
	js	blame
	movl	$16, %eax		/* ioctl */
	movq	%r15, %rdi
	movl	$VERSION, %esi
	leaq	version(%rip), %rdx
	syscall
	movl	$7, %ebx
	testq	%rax, %rax
	jnz	blame
	cmpl	$THIS_VERSION, version(%rip)
	jne	blame

	leaq	began(%rip), %rsi
	call	now
	movl	$ROUNDS, %r12d
	movabsq	$VALUE, %r13
	/* Nothing to give back the first time: only the call. */
	leaq	command(%rip), %rsi
1:	movl	$BC_TRANSACTION, command(%rip)
	movl	$ANSWER, data + CODE(%rip)
	movq	%r13, message(%rip)
	call	talk
	movl	$8, %ebx
	cmpl	$BR_REPLY, told(%rip)
	jne	blame
	movl	$9, %ebx
	cmpq	$8, DATA_SIZE(%rax)
	jne	blame
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	/* The child answers with the next number, in this process's own mapping. */
	movq	%rax, %rcx
	subq	mapping(%rip), %rcx
	movl	$10, %ebx
	cmpq	$MAP_SIZE, %rcx
	jae	blame
	incq	%r13
	movl	$11, %ebx
	cmpq	%r13, (%rax)
	jne	blame
	leaq	commands(%rip), %rsi
	decl	%r12d
	jnz	1b
	leaq	ended(%rip), %rsi
	call	now

	/* A pipe made after the child was, with a number in it. The child gets the end to read. */
	movl	$22, %eax		/* pipe */
	leaq	handed(%rip), %rdi
	syscall
	movl	$14, %ebx
	testq	%rax, %rax
	jnz	blame
	movq	%r13, message(%rip)
	movl	$1, %eax		/* write */
	movl	handed + 4(%rip), %edi
	leaq	message(%rip), %rsi
	movl	$8, %edx
	syscall
	movl	$15, %ebx
	cmpq	$8, %rax
	jne	blame
	movl	handed(%rip), %eax
	movl	%eax, file + OBJECT_FD(%rip)
	leaq	file(%rip), %rax
	movq	%rax, data + DATA_AT(%rip)
	movq	$OBJECT_SIZE, data + DATA_SIZE(%rip)
	leaq	file_at(%rip), %rax
	movq	%rax, data + OBJECTS_AT(%rip)
	movq	$8, data + OBJECTS_SIZE(%rip)
	movl	$GIVE, data + CODE(%rip)
	leaq	commands(%rip), %rsi
	call	talk
	movl	$16, %ebx
	cmpl	$BR_REPLY, told(%rip)
	jne	blame
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	incq	%r13
	movl	$17, %ebx
	cmpq	%r13, (%rax)
	jne	blame

	/* The message holds an object of this process, which the child calls before it answers. */
	leaq	object(%rip), %rax
	movq	%rax, data + DATA_AT(%rip)
	movl	$CALL_BACK, data + CODE(%rip)
	leaq	commands(%rip), %rsi
	call	talk
	movl	$18, %ebx
	cmpl	$BR_TRANSACTION, told(%rip)
	jne	blame
	movl	$19, %ebx
	cmpq	$OBJECT, (%rax)
	jne	blame
	cmpq	$COOKIE, TARGET_COOKIE(%rax)
	jne	blame
	cmpl	%r14d, SENDER(%rax)
	jne	blame
	movq	%r13, message(%rip)
	leaq	message(%rip), %rcx
	movq	%rcx, data + DATA_AT(%rip)
	movq	$8, data + DATA_SIZE(%rip)
	movq	$0, data + OBJECTS_SIZE(%rip)
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	movl	$BC_REPLY, command(%rip)
	leaq	commands(%rip), %rsi
	call	talk
	movl	$20, %ebx
	cmpl	$BR_REPLY, told(%rip)
	jne	blame
	/* The child's answer is the one after what the object said. */
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	incq	%r13
	movl	$21, %ebx
	cmpq	%r13, (%rax)
	jne	blame

	/* A number the child only gets: this process does not wait for it to be read. */
	movl	$BC_TRANSACTION, command(%rip)
	movl	$REMEMBER, data + CODE(%rip)
	movl	$ONE_WAY, data + FLAGS(%rip)
	movq	%r13, message(%rip)
	movq	$(data_end - commands), exchange(%rip)
	leaq	commands(%rip), %rax
	movq	%rax, exchange + 16(%rip)
	movq	$0, exchange + 8(%rip)
	movq	$0, exchange + 24(%rip)
	movq	$0, exchange + 32(%rip)
	movl	$16, %eax		/* ioctl */
	movq	%r15, %rdi
	movl	$WRITE_READ, %esi
	leaq	exchange(%rip), %rdx
	syscall
	movl	$22, %ebx
	testq	%rax, %rax
	jnz	blame
	movl	$0, data + FLAGS(%rip)
	movl	$RECALL, data + CODE(%rip)
	movq	$0, message(%rip)
	leaq	command(%rip), %rsi
	call	talk
	movl	$23, %ebx
	cmpl	$BR_REPLY, told(%rip)
	jne	blame
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	incq	%r13
	movl	$24, %ebx
	cmpq	%r13, (%rax)
	jne	blame

	/* A call that is never answered: the one called ends first. */
	movl	$END, data + CODE(%rip)
	leaq	commands(%rip), %rsi
	call	talk
	movl	$12, %ebx
	cmpl	$BR_DEAD_REPLY, told(%rip)
	jne	blame
	call	await
	movl	$13, %ebx
	cmpl	$(CHILD_STATUS << 8), %eax
	jne	failed

	/* The time of one call, in nanoseconds, over the digits of the line. */
	movq	ended(%rip), %rax
	subq	began(%rip), %rax
	imulq	$1000000000, %rax, %rax
	addq	ended + 8(%rip), %rax
	subq	began + 8(%rip), %rax
	xorl	%edx, %edx
	movl	$ROUNDS, %ecx
	divq	%rcx
	movl	$10, %ecx
	leaq	digits_end(%rip), %rdi
2:	xorl	%edx, %edx
	divq	%rcx
	addl	$'0', %edx
	decq	%rdi
	movb	%dl, (%rdi)
	testq	%rax, %rax
	jnz	2b
	movl	$1, %eax		/* write */
	movl	$1, %edi
	leaq	line(%rip), %rsi
	movl	$(line_end - line), %edx
	syscall
	movl	$7, %ebx
failed:
	movl	$231, %eax		/* exit_group */
	movl	%ebx, %edi
	syscall
	ud2

/*
 * A check failed while the child was there. When the child ended by itself, its status says
 * more than this program's check does. Otherwise it is ended here.
 */
blame:
	movl	$62, %eax		/* kill */
	movq	%r14, %rdi
	movl	$9, %esi		/* SIGKILL */
	syscall
	call	await
	shrl	$8, %eax
	jz	failed
	movl	%eax, %ebx
	jmp	failed

/* The child: binder's context manager, which answers a number with the next one. */
manager:
	call	open_binder
	movl	$31, %ebx
	js	failed
	movl	$16, %eax		/* ioctl */
	movq	%r15, %rdi
	movl	$CONTEXT_MGR, %esi
	leaq	manager_object(%rip), %rdx
	syscall
	movl	$32, %ebx
	testq	%rax, %rax
	jnz	failed
	movl	$1, %eax		/* write */
	movl	ready + 4(%rip), %edi
	leaq	binder_name(%rip), %rsi
	movl	$1, %edx
	syscall
	movl	$33, %ebx
	cmpq	$1, %rax
	jne	failed
	/* The first time it only says that it is here to be called. */
	movl	$BC_ENTER_LOOPER, data_end - 4(%rip)
	leaq	data_end - 4(%rip), %rsi
1:	call	talk
	movl	$34, %ebx
	cmpl	$BR_TRANSACTION, told(%rip)
	jne	failed
	movl	$CHILD_STATUS, %ebx
	cmpl	$END, CODE(%rax)
	je	failed
	cmpl	$REMEMBER, CODE(%rax)
	je	5f
	/* The program that calls is the kernel's first process. */
	movl	$35, %ebx
	cmpl	$1, SENDER(%rax)
	jne	failed
	movl	$36, %ebx
	cmpl	$GIVE, CODE(%rax)
	je	3f
	cmpl	$CALL_BACK, CODE(%rax)
	je	4f
	cmpq	$8, DATA_SIZE(%rax)
	jne	failed
	cmpl	$RECALL, CODE(%rax)
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	movq	(%rax), %rcx
	jne	2f
	movq	remembered(%rip), %rcx
2:	incq	%rcx
	movq	%rcx, message(%rip)
	movl	$BC_REPLY, command(%rip)
	movl	$0, data_end - 4(%rip)	/* the looper's command was here */
	leaq	commands(%rip), %rsi
	jmp	1b
	/* The message holds a file: its number is one of this process's own by now. */
3:	cmpq	$OBJECT_SIZE, DATA_SIZE(%rax)
	jne	failed
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	movl	$37, %ebx
	cmpl	$TYPE_FD, (%rax)
	jne	failed
	movl	OBJECT_FD(%rax), %edi
	xorl	%eax, %eax		/* read */
	leaq	message(%rip), %rsi
	movl	$8, %edx
	syscall
	movl	$38, %ebx
	cmpq	$8, %rax
	jne	failed
	movq	message(%rip), %rcx
	jmp	2b
	/*
	 * The message holds an object of the program: here it is a handle, good for as long as
	 * the message is not given back.
	 */
4:	movl	$39, %ebx
	cmpq	$OBJECT_SIZE, DATA_SIZE(%rax)
	jne	failed
	movq	DATA_AT(%rax), %rax
	movq	%rax, used(%rip)
	movl	$40, %ebx
	cmpl	$TYPE_HANDLE, (%rax)
	jne	failed
	movl	OBJECT_HANDLE(%rax), %ecx
	movl	%ecx, data(%rip)
	movl	$BC_TRANSACTION, command(%rip)
	leaq	command(%rip), %rsi
	call	talk
	movl	$41, %ebx
	cmpl	$BR_REPLY, told(%rip)
	jne	failed
	movl	$42, %ebx
	cmpq	$8, DATA_SIZE(%rax)
	jne	failed
	/* This one message is never given back: it ends with the process. */
	movq	DATA_AT(%rax), %rax
	movq	(%rax), %rcx
	jmp	2b
	/* Nobody waits for an answer to this one. Its message is not given back either. */
5:	movl	$43, %ebx
	cmpl	$ONE_WAY, FLAGS(%rax)
	jne	failed
	movq	DATA_AT(%rax), %rax
	movq	(%rax), %rax
	movq	%rax, remembered(%rip)
	leaq	data_end(%rip), %rsi
	jmp	1b

/* Opens the device into r15 and maps it. Negative when either fails. */
open_binder:
	movl	$2, %eax		/* open */
	leaq	binder_path(%rip), %rdi
	movl	$O_RDWR_CLOEXEC, %esi
	xorl	%edx, %edx
	syscall
	testq	%rax, %rax
	js	1f
	movq	%rax, %r15
	movl	$9, %eax		/* mmap */
	xorl	%edi, %edi
	movl	$MAP_SIZE, %esi
	movl	$PROT_READ, %edx
	movl	$MAP_FLAGS, %r10d
	movq	%r15, %r8
	xorl	%r9d, %r9d
	syscall
	movq	%rax, mapping(%rip)
	leaq	message(%rip), %rcx
	movq	%rcx, data + DATA_AT(%rip)
	movq	$8, data + DATA_SIZE(%rip)
	testq	%rax, %rax
1:	ret

/*
 * Gives binder the commands from rsi to the end of the transaction, and waits until it tells
 * something other than that it took them: the code goes to `told`, and rax points at what came
 * with it.
 */
talk:
	leaq	data_end(%rip), %rax
	subq	%rsi, %rax
	movq	%rax, exchange(%rip)
	movq	%rsi, exchange + 16(%rip)
1:	movq	$0, exchange + 8(%rip)
	movq	$(answers_end - answers), exchange + 24(%rip)
	movq	$0, exchange + 32(%rip)
	leaq	answers(%rip), %rax
	movq	%rax, exchange + 40(%rip)
	movl	$16, %eax		/* ioctl */
	movq	%r15, %rdi
	movl	$WRITE_READ, %esi
	leaq	exchange(%rip), %rdx
	syscall
	movl	$0, told(%rip)
	testq	%rax, %rax
	jnz	3f
	leaq	answers(%rip), %rax
	movq	%rax, %r8
	addq	exchange + 32(%rip), %r8
2:	cmpq	%r8, %rax
	jae	4f
	movl	(%rax), %ecx
	addq	$4, %rax
	cmpl	$BR_NOOP, %ecx
	je	2b
	cmpl	$BR_COMPLETE, %ecx
	je	2b
	/* The four that come with two words: the others' references to this process's object. */
	movl	%ecx, %edx
	subl	$BR_INCREFS, %edx
	cmpl	$(BR_DECREFS - BR_INCREFS), %edx
	ja	5f
	addq	$16, %rax
	jmp	2b
5:	movl	%ecx, told(%rip)
3:	ret
	/* Nothing more to give it, only to wait. */
4:	movq	$0, exchange(%rip)
	jmp	1b

/* Waits for process r14 to end; its status goes to eax. */
await:
	movl	$61, %eax		/* wait4 */
	movq	%r14, %rdi
	leaq	child_status(%rip), %rsi
	xorl	%edx, %edx
	xorl	%r10d, %r10d
	syscall
	movl	child_status(%rip), %eax
	ret

/* The time now, to the timespec at rsi. */
now:
	movl	$228, %eax		/* clock_gettime */
	movl	$CLOCK_MONOTONIC, %edi
	syscall
	ret

	.section .rodata
directory:
	.asciz	"/dev/binderfs"
binder_path:
	.asciz	"/dev/binderfs/binder"
binder_name:
	.asciz	"binder"
	.balign	8
/* What the child is as the context manager: one that takes files. */
manager_object:
	.long	TYPE_BINDER, ACCEPTS_FDS
	.quad	0, 0
/* Where the object is in the message that hands a file over. */
file_at:
	.quad	0

	.data
line:
	.ascii	"init: a binder call and its answer took "
digits:
	.ascii	"            "
digits_end:
	.ascii	" ns\n"
line_end:

	.balign	8
/* The message that hands a file over. */
file:
	.long	TYPE_FD, 0
	.quad	0, 0
/* The message that hands over an object of the program's own. */
object:
	.long	TYPE_BINDER, 0
	.quad	OBJECT, COOKIE

	.balign	16
	.skip	4
/* What is given to binder: the buffer of the last message back, then a new message. */
commands:
	.long	BC_FREE_BUFFER
used:
	.quad	0
command:
	.long	0
data:
	.skip	64
data_end:

	.bss
	.balign	8
/* struct binder_write_read */
exchange:
	.skip	48
answers:
	.skip	256
answers_end:
message:
	.skip	8
mapping:
	.skip	8
began:
	.skip	16
ended:
	.skip	16
ready:
	.skip	8
handed:
	.skip	8
remembered:
	.skip	8
version:
	.skip	4
told:
	.skip	4
child_status:
	.skip	4
byte:
	.skip	1

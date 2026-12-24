// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Threads that another process stops, reads and lets go of (ptrace), as the program that writes
 * down why an Android app crashed or hangs does with every thread of it, while their process is
 * copied (fork) again and again. The kernel's first program runs this from its disk.
 *
 * Each thread has registers nobody else would give it, others each time, and then makes a call that
 * may wait, or touches address 0. After it, each register a call leaves alone, the stack pointer and
 * the thread pointer have to be what they were, and so do the words the thread wrote. A touch of
 * address 0 comes to a handler, which has to find the thread's registers in its frame, and has the
 * thread go on behind the touch.
 *
 * Then two processes do so one after the other: the second is refused while the first has the
 * threads, and has them once the first let go of them, and once it ended without doing so.
 *
 * It ends with 7 when all is right. Otherwise it says what is not, and ends with 1.
 */

typedef unsigned long word;
typedef unsigned int half;

#define ANSWER 7
#define PAGE 4096
#define ROUNDS 40
#define THREADS 8
#define TOUCHERS 6		/* the threads from this one on touch address 0 */
#define STACK 32768

#define SIGTRAP 5
#define SIGSEGV 11
#define SIGCHLD 17
#define SIGNAL_INFO 0x04000004UL	/* SA_SIGINFO | SA_RESTORER */
#define NOT_THERE 1			/* SEGV_MAPERR */
#define AGAIN (-11)
#define NOT_ALLOWED (-1)

#define WAIT_OWN 128			/* FUTEX_WAIT | FUTEX_PRIVATE_FLAG */
#define WAKE_OWN 129
#define WAIT_ANY 0
#define WAKE_ANY 1

#define NO_WAIT 1			/* WNOHANG */
#define ANY_KIND 0x40000000		/* __WALL */
#define DETACH 17
#define GET_SET 0x4204
#define SEIZE 0x4206
#define INTERRUPT 0x4207
#define STOPPED (SIGTRAP | 128 << 8)	/* PTRACE_EVENT_STOP */
#define SET_GENERAL 1			/* NT_PRSTATUS */
#define SET_POINTER 0x401		/* NT_ARM_TLS */

/*
 * What a thread has for itself, on a page of its own. Its thread pointer is where this is, and the
 * code below knows the first words by their place.
 */
struct own {
	word self;		/* 0: where this is */
	word sp;		/* 8: the stack pointer at the call */
	word seed;		/* 16: what its registers come from */
	word bad;		/* 24: the bits that were not as before */
	word result;		/* 32 */
	word base;		/* 40: the stack pointer to go back to */
	word number;		/* 48: the call and its arguments */
	word arg[6];		/* 56 */
	word count;
	word touching;
	word touched;
	half gone;
	char byte;
} __attribute__((aligned(PAGE)));

_Static_assert(__builtin_offsetof(struct own, base) == 40, "the code below has other places");
_Static_assert(__builtin_offsetof(struct own, arg) == 56, "the code below has other places");

/* Makes the call of `own` with registers of its seed. Where the thread pointer points after. */
struct own *kept(struct own *own);
/* The same with a touch of address 0 in place of the call. */
struct own *touch(struct own *own);
/* Starts work() on the stack that ends at `top`, with the thread pointer `own`. Its number. */
long start_thread(word top, struct own *own);
void handled(void);
void work(struct own *own);
void begin(void);

#if defined(__x86_64__)

enum { READ = 0, WRITE = 1, SIGACTION = 13, FORK = 57, EXIT = 60, WAIT4 = 61, PTRACE = 101,
       FUTEX = 202, EXIT_ALL = 231, PIPE = 293 };

static long call(long number, long a, long b, long c, long d)
{
	register long r10 __asm__("r10") = d;
	long result;

	__asm__ volatile("syscall" : "=a" (result)
			 : "a" (number), "D" (a), "S" (b), "d" (c), "r" (r10)
			 : "rcx", "r11", "memory");
	return result;
}

static long copy_process(void)
{
	return call(FORK, 0, 0, 0, 0);
}

static struct own *thread_pointer(void)
{
	struct own *own;

	__asm__ volatile("movq %%fs:0, %0" : "=r" (own));
	return own;
}

/* The registers of a handler's frame (struct ucontext), and those of ptrace. */
#define FRAME_AT 40
#define FRAME_RESULT 13
#define FRAME_PC 16
#define TOUCH_LENGTH 3
#define PTRACE_SP 19
#define PTRACE_POINTER 21

static word frame_bad(const word *frame, word seed)
{
	return (frame[11] ^ (seed + 1)) | (frame[10] ^ (seed + 2)) | (frame[4] ^ (seed + 3)) |
	       (frame[5] ^ (seed + 4)) | (frame[6] ^ (seed + 5)) | (frame[7] ^ (seed + 6));
}

#define WITH_REGISTERS(name, how)						\
"	.globl " name "\n"							\
name ":	pushq %rbp\n"								\
"	pushq %rbx\n"								\
"	pushq %r12\n"								\
"	pushq %r13\n"								\
"	pushq %r14\n"								\
"	pushq %r15\n"								\
"	movq %rsp, 40(%rdi)\n"							\
"	movq 16(%rdi), %rax\n"							\
"	movq %rax, %rcx\n"							\
"	andl $15, %ecx\n"							\
"	shll $4, %ecx\n"							\
"	subq %rcx, %rsp\n"							\
"	movq %rsp, 8(%rdi)\n"							\
"	leaq 1(%rax), %rbx\n"							\
"	leaq 2(%rax), %rbp\n"							\
"	leaq 3(%rax), %r12\n"							\
"	leaq 4(%rax), %r13\n"							\
"	leaq 5(%rax), %r14\n"							\
"	leaq 6(%rax), %r15\n"							\
"	movq 48(%rdi), %rax\n"							\
"	movq 64(%rdi), %rsi\n"							\
"	movq 72(%rdi), %rdx\n"							\
"	movq 80(%rdi), %r10\n"							\
"	movq 88(%rdi), %r8\n"							\
"	movq 96(%rdi), %r9\n"							\
"	movq 56(%rdi), %rdi\n"							\
how										\
"	movq %fs:0, %rcx\n"							\
"	movq %rax, 32(%rcx)\n"							\
"	movq 16(%rcx), %rdx\n"							\
"	leaq 1(%rdx), %rsi\n"							\
"	xorq %rbx, %rsi\n"							\
"	leaq 2(%rdx), %rdi\n"							\
"	xorq %rbp, %rdi\n"							\
"	orq %rdi, %rsi\n"							\
"	leaq 3(%rdx), %rdi\n"							\
"	xorq %r12, %rdi\n"							\
"	orq %rdi, %rsi\n"							\
"	leaq 4(%rdx), %rdi\n"							\
"	xorq %r13, %rdi\n"							\
"	orq %rdi, %rsi\n"							\
"	leaq 5(%rdx), %rdi\n"							\
"	xorq %r14, %rdi\n"							\
"	orq %rdi, %rsi\n"							\
"	leaq 6(%rdx), %rdi\n"							\
"	xorq %r15, %rdi\n"							\
"	orq %rdi, %rsi\n"							\
"	movq 8(%rcx), %rdi\n"							\
"	xorq %rsp, %rdi\n"							\
"	orq %rdi, %rsi\n"							\
"	movq %rsi, 24(%rcx)\n"							\
"	movq %rcx, %rax\n"							\
"	movq 40(%rcx), %rsp\n"							\
"	popq %r15\n"								\
"	popq %r14\n"								\
"	popq %r13\n"								\
"	popq %r12\n"								\
"	popq %rbx\n"								\
"	popq %rbp\n"								\
"	ret\n"

__asm__(
"	.text\n"
"	.globl _start\n"
"_start:	xorl %ebp, %ebp\n"
"	andq $-16, %rsp\n"
"	call begin\n"
"	ud2\n"
"	.globl start_thread\n"
"start_thread:	movq %rsi, %r8\n"
"	movq %rdi, %rsi\n"
"	movl $0xd0f00, %edi\n"
"	xorl %edx, %edx\n"
"	xorl %r10d, %r10d\n"
"	movl $56, %eax\n"
"	syscall\n"
"	testq %rax, %rax\n"
"	jnz 1f\n"
"	xorl %ebp, %ebp\n"
"	movq %fs:0, %rdi\n"
"	call work\n"
"	ud2\n"
"1:	ret\n"
"	.globl handled\n"
"handled:	movl $15, %eax\n"
"	syscall\n"
"	ud2\n"
WITH_REGISTERS("kept", "	syscall\n")
WITH_REGISTERS("touch", "	xorl %eax, %eax\n	movq (%rax), %rax\n"));

#elif defined(__aarch64__)

enum { READ = 63, WRITE = 64, SIGACTION = 134, EXIT = 93, WAIT4 = 260, PTRACE = 117, FUTEX = 98,
       EXIT_ALL = 94, PIPE = 59, CLONE = 220 };

static long call(long number, long a, long b, long c, long d)
{
	register long x8 __asm__("x8") = number;
	register long x0 __asm__("x0") = a;
	register long x1 __asm__("x1") = b;
	register long x2 __asm__("x2") = c;
	register long x3 __asm__("x3") = d;
	register long x4 __asm__("x4") = 0;

	__asm__ volatile("svc #0" : "+r" (x0)
			 : "r" (x8), "r" (x1), "r" (x2), "r" (x3), "r" (x4) : "memory");
	return x0;
}

static long copy_process(void)
{
	return call(CLONE, SIGCHLD, 0, 0, 0);
}

static struct own *thread_pointer(void)
{
	struct own *own;

	__asm__ volatile("mrs %0, tpidr_el0" : "=r" (own));
	return own;
}

/* The registers of a handler's frame (struct ucontext, x0 on), and those of ptrace. */
#define FRAME_AT 184
#define FRAME_RESULT 0
#define FRAME_PC 32
#define TOUCH_LENGTH 4
#define PTRACE_SP 31

static word frame_bad(const word *frame, word seed)
{
	word at, bad = 0;

	for (at = 6; at <= 30; at++)
		if (at != 8)
			bad |= frame[at] ^ (seed + at);
	return bad;
}

#define EACH "	.irp r,6,7,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30\n"

#define WITH_REGISTERS(name, how)						\
"	.globl " name "\n"							\
name ":	stp x29, x30, [sp, #-96]!\n"						\
"	stp x19, x20, [sp, #16]\n"						\
"	stp x21, x22, [sp, #32]\n"						\
"	stp x23, x24, [sp, #48]\n"						\
"	stp x25, x26, [sp, #64]\n"						\
"	stp x27, x28, [sp, #80]\n"						\
"	mov x1, sp\n"								\
"	str x1, [x0, #40]\n"							\
"	ldr x2, [x0, #16]\n"							\
"	and x3, x2, #15\n"							\
"	sub x1, x1, x3, lsl #4\n"						\
"	mov sp, x1\n"								\
"	str x1, [x0, #8]\n"							\
EACH										\
"	add x\\r, x2, #\\r\n"							\
"	.endr\n"								\
"	ldr x8, [x0, #48]\n"							\
"	ldp x4, x5, [x0, #88]\n"						\
"	ldp x2, x3, [x0, #72]\n"						\
"	ldp x0, x1, [x0, #56]\n"						\
how										\
"	mrs x1, tpidr_el0\n"							\
"	str x0, [x1, #32]\n"							\
"	ldr x2, [x1, #16]\n"							\
"	mov x5, #0\n"								\
EACH										\
"	add x3, x2, #\\r\n"							\
"	eor x3, x3, x\\r\n"							\
"	orr x5, x5, x3\n"							\
"	.endr\n"								\
"	mov x3, sp\n"								\
"	ldr x4, [x1, #8]\n"							\
"	eor x3, x3, x4\n"							\
"	orr x5, x5, x3\n"							\
"	str x5, [x1, #24]\n"							\
"	mov x0, x1\n"								\
"	ldr x3, [x1, #40]\n"							\
"	mov sp, x3\n"								\
"	ldp x19, x20, [sp, #16]\n"						\
"	ldp x21, x22, [sp, #32]\n"						\
"	ldp x23, x24, [sp, #48]\n"						\
"	ldp x25, x26, [sp, #64]\n"						\
"	ldp x27, x28, [sp, #80]\n"						\
"	ldp x29, x30, [sp], #96\n"						\
"	ret\n"

__asm__(
"	.text\n"
"	.globl _start\n"
"_start:	mov x29, #0\n"
"	bl begin\n"
"	brk #1\n"
"	.globl start_thread\n"
"start_thread:	mov x3, x1\n"
"	mov x1, x0\n"
"	mov x0, #0x0f00\n"
"	movk x0, #0xd, lsl #16\n"
"	mov x2, #0\n"
"	mov x4, #0\n"
"	mov x8, #220\n"
"	svc #0\n"
"	cbnz x0, 1f\n"
"	mov x29, #0\n"
"	mrs x0, tpidr_el0\n"
"	bl work\n"
"	brk #1\n"
"1:	ret\n"
"	.globl handled\n"
"handled:	mov x8, #139\n"
"	svc #0\n"
"	brk #1\n"
WITH_REGISTERS("kept", "	svc #0\n")
WITH_REGISTERS("touch", "	mov x0, #0\n	ldr x0, [x0]\n"));

#else
#error "this processor has no calls here"
#endif

/* The compiler may make calls of these for loops and copies, library or not. */
void *memset(void *to, int value, word length);
void *memcpy(void *to, const void *from, word length);
void *memset(void *to, int value, word length)
{
	volatile char *at = to;

	while (length--)
		*at++ = (char)value;
	return to;
}
void *memcpy(void *to, const void *from, word length)
{
	volatile char *at = to;
	const char *of = from;

	while (length--)
		*at++ = *of++;
	return to;
}

static struct own owns[THREADS];
static char stacks[THREADS][STACK] __attribute__((aligned(PAGE)));
static long numbers[THREADS];

/* Two threads take turns: a word each pair waits on, and pipes for the third pair. */
static struct { half turn, end; } pairs[2];
static int pipes[2][2];
static volatile half done;

/* One line, in one write: the text and two numbers. */
static __attribute__((noreturn)) void wrong(const char *what, word one, word two)
{
	const word numbers_of[2] = { one, two };
	char line[256];
	word at = 0, part;
	const char *from;
	int digit;

	for (from = "traced: "; *from; from++)
		line[at++] = *from;
	for (from = what; *from && at < 200; from++)
		line[at++] = *from;
	for (part = 0; part < 2; part++) {
		line[at++] = ' ';
		for (digit = 60; digit >= 0; digit -= 4)
			line[at++] = "0123456789abcdef"[numbers_of[part] >> digit & 15];
	}
	line[at++] = '\n';
	call(WRITE, 1, (long)line, (long)at, 0);
	for (;;)
		call(EXIT_ALL, 1, 0, 0, 0);
}

static long must(long result, const char *what)
{
	if (result < 0 && result >= -4095)
		wrong(what, (word)-result, 0);
	return result;
}

static void on_fault(int signal, char *info, char *context)
{
	struct own *own = thread_pointer();
	word *frame = (word *)(context + FRAME_AT);
	word address = *(word *)(info + 16);
	word bad;

	(void)signal;
	/* The process's first thread has no pointer of its own, and touches nothing. */
	if (own < owns || own >= owns + THREADS || !own->touching)
		wrong("a thread touched, at address and code:", address, frame[FRAME_PC]);
	if (address || *(int *)(info + 8) != NOT_THERE)
		wrong("a touch of address 0 came as another:", address, *(int *)(info + 8));
	bad = frame_bad(frame, own->seed);
	if (bad)
		wrong("a handler's frame has other registers, thread and bits:", own - owns, bad);
	own->touching = 0;
	own->touched++;
	frame[FRAME_RESULT] = ANSWER;
	frame[FRAME_PC] += TOUCH_LENGTH;
}

/* After the call or the touch: everything is as it was, and other registers are next. */
static long looked(struct own *own, struct own *after, word count)
{
	if (after != own)
		wrong("a thread has another thread pointer:", (word)own, (word)after);
	if (own->bad)
		wrong("a thread has other registers, thread and bits:", own - owns, own->bad);
	if (own->count != count)
		wrong("a thread lost what it wrote, had and has:", count, own->count);
	own->seed += 0x0001000100010011UL;
	return (long)own->result;
}

static long kept_call(struct own *own, word count, long number, long a, long b, long c)
{
	own->number = number;
	own->arg[0] = a;
	own->arg[1] = b;
	own->arg[2] = c;
	own->arg[3] = 0;
	return looked(own, kept(own), count);
}

/* Two threads wake each other through a word, in the queues that `wait` and `wake` say. */
static void take_turns(struct own *own, half side, half pair, long wait, long wake)
{
	half *turn = &pairs[pair].turn;
	word count = 0;
	for (;;) {
		half now;
		long result;

		while ((now = __atomic_load_n(turn, __ATOMIC_ACQUIRE)) != side) {
			result = kept_call(own, count, FUTEX, (long)turn, wait, now);
			if (result && result != AGAIN)
				wrong("a wait for a word ended with:", (word)-result, pair);
		}
		own->count = ++count;
		if (pairs[pair].end)
			return;
		if (done)
			pairs[pair].end = 1;
		now = pairs[pair].end;
		__atomic_store_n(turn, !side, __ATOMIC_RELEASE);
		result = kept_call(own, count, FUTEX, (long)turn, wake, 1);
		if (result < 0 || result > 1)
			wrong("a wake ended with:", (word)-result, pair);
		if (now)
			return;
	}
}

static void pass_bytes(struct own *own, half side)
{
	word count = 0;

	for (;;) {
		long result = kept_call(own, count, READ, pipes[side][0], (long)&own->byte, 1);
		char end;

		if (result != 1)
			wrong("a read of a pipe ended with:", (word)-result, side);
		own->count = ++count;
		end = own->byte;
		if (end == 2)
			return;
		/* The other one ends on a 2, and this one with it. */
		own->byte = done ? 2 : 1;
		end = own->byte;
		result = kept_call(own, count, WRITE, pipes[!side][1], (long)&own->byte, 1);
		if (result != 1)
			wrong("a write to a pipe ended with:", (word)-result, side);
		if (end == 2)
			return;
	}
}

static void touch_nothing(struct own *own)
{
	word count = 0;

	do {
		/* A call in between: it goes on with the registers it began with, not the touch's. */
		long result = kept_call(own, count, FUTEX, (long)&own->gone, WAIT_OWN, 1);

		if (result != AGAIN)
			wrong("a wait for another value ended with:", (word)-result, 0);
		own->touching = 1;
		if (looked(own, touch(own), count) != ANSWER)
			wrong("a thread went on without its handler's answer:", own->result, 0);
		own->count = ++count;
		if (own->touched != count)
			wrong("a touch was handled this often, not so often:", own->touched, count);
	} while (!done);
}

void work(struct own *own)
{
	half number = (half)(own - owns);

	switch (number / 2) {
	case 0:
		take_turns(own, number & 1, 0, WAIT_OWN, WAKE_OWN);
		break;
	case 1:
		take_turns(own, number & 1, 1, WAIT_ANY, WAKE_ANY);
		break;
	case 2:
		pass_bytes(own, number & 1);
		break;
	default:
		touch_nothing(own);
	}
	__atomic_store_n(&own->gone, 1, __ATOMIC_RELEASE);
	call(FUTEX, (long)&own->gone, WAKE_OWN, 1, 0);
	for (;;)
		call(EXIT, 0, 0, 0, 0);
}

/* The signal each thread was stopped on its way to, 0 for none. */
static long stopped_by[THREADS];

/* Stops every thread and reads its registers. They stay stopped. */
static void stop_all(void)
{
	word at;

	for (at = 0; at < THREADS; at++) {
		must(call(PTRACE, SEIZE, numbers[at], 0, 0), "seizing a thread failed:");
		must(call(PTRACE, INTERRUPT, numbers[at], 0, 0), "interrupting a thread failed:");
	}
	for (at = 0; at < THREADS; at++) {
		word registers[64] = { 0 };
		struct { word *at; word length; } part = { registers, sizeof(registers) };
		word low = (word)stacks[at], sp;
		int status = 0;

		if (must(call(WAIT4, numbers[at], (long)&status, ANY_KIND, 0),
			 "waiting for a thread to stop failed:") != numbers[at] ||
		    (status & 0xff) != 0x7f)
			wrong("a thread did not stop:", at, status);
		stopped_by[at] = status >> 8 == STOPPED ? 0 : status >> 8;
		if (stopped_by[at] && (stopped_by[at] != SIGSEGV || at < TOUCHERS))
			wrong("a thread stopped for something else:", at, status);
		must(call(PTRACE, GET_SET, numbers[at], SET_GENERAL, (long)&part),
		     "reading a thread's registers failed:");
		sp = registers[PTRACE_SP];
		if (sp <= low || sp > low + STACK)
			wrong("a stopped thread has another stack pointer:", at, sp);
#if defined(__aarch64__)
		part.at = registers;
		part.length = sizeof(registers);
		must(call(PTRACE, GET_SET, numbers[at], SET_POINTER, (long)&part),
		     "reading a thread's pointer failed:");
		if (registers[0] != (word)&owns[at])
			wrong("a stopped thread has another thread pointer:", at, registers[0]);
#else
		if (registers[PTRACE_POINTER] != (word)&owns[at])
			wrong("a stopped thread has another thread pointer:", at,
			      registers[PTRACE_POINTER]);
#endif
	}
}

static void let_all_go(void)
{
	word at;

	for (at = 0; at < THREADS; at++)
		must(call(PTRACE, DETACH, numbers[at], 0, stopped_by[at]),
		     "letting a thread go failed:");
}

static void tell(const int *pipe)
{
	char byte = 1;

	if (call(WRITE, pipe[1], (long)&byte, 1, 0) != 1)
		wrong("telling the other process failed", 0, 0);
}

static void hear(const int *pipe)
{
	char byte;

	if (call(READ, pipe[0], (long)&byte, 1, 0) != 1)
		wrong("hearing of the other process failed", 0, 0);
}

/* Waits for the next child to end, which has to be `process`, and well. */
static void ends_well(long process, const char *what)
{
	int status = 0;
	long ended = must(call(WAIT4, -1, (long)&status, 0, 0), what);

	if (ended != process || status != ANSWER << 8)
		wrong(what, status, ended);
}

static __attribute__((noreturn)) void leave(long status)
{
	for (;;)
		call(EXIT_ALL, status, 0, 0, 0);
}

/* Copies the process, and has the copy write where the threads do, until `process` ended. */
static void copy_until(long process)
{
	for (;;) {
		int status = 0;
		long ended = must(call(WAIT4, process, (long)&status, NO_WAIT, 0),
				  "waiting for the process that stops the threads failed:");
		long child;
		word at;

		if (ended == process) {
			if (status != ANSWER << 8)
				wrong("the process that stops the threads ended with:", status, 0);
			return;
		}
		child = must(copy_process(), "copying the process failed:");
		if (!child) {
			/* What the threads go on with is not this. */
			for (at = 0; at < THREADS; at++) {
				owns[at].count = ~0UL;
				owns[at].seed = 0;
				stacks[at][STACK - 1] = 1;
			}
			leave(ANSWER);
		}
		if (must(call(WAIT4, child, (long)&status, 0, 0), "waiting for a copy failed:") != child ||
		    status != ANSWER << 8)
			wrong("a copy of the process ended with:", status, 0);
	}
}

/* Two processes that want the threads: see the top. */
static void two_after_another(void)
{
	int to_first[2], to_second[2];
	long first, second;

	must(call(PIPE, (long)to_first, 0, 0, 0), "a pipe failed:");
	must(call(PIPE, (long)to_second, 0, 0, 0), "a pipe failed:");
	first = must(copy_process(), "copying the process failed:");
	if (!first) {
		stop_all();
		tell(to_second);
		hear(to_first);
		let_all_go();
		tell(to_second);
		hear(to_first);
		stop_all();
		/* It ends with the threads stopped: they go on by that. */
		leave(ANSWER);
	}
	second = must(copy_process(), "copying the process failed:");
	if (!second) {
		word at;

		hear(to_second);
		for (at = 0; at < THREADS; at++) {
			long result = call(PTRACE, SEIZE, numbers[at], 0, 0);

			if (result != NOT_ALLOWED)
				wrong("a thread another process has was seized:", at, result);
		}
		tell(to_first);
		hear(to_second);
		stop_all();
		let_all_go();
		tell(to_first);
		hear(to_second);
		stop_all();
		let_all_go();
		leave(ANSWER);
	}
	ends_well(first, "the first of two that stop the threads ended with:");
	tell(to_second);
	ends_well(second, "the second of two that stop the threads ended with:");
}

void begin(void)
{
	struct { void (*handler)(int, char *, char *); word flags; void (*restorer)(void);
		 word held; } action = { on_fault, SIGNAL_INFO, handled, 0 };
	static const char well[] =
		"traced: threads that others stopped and let go kept their registers and memory\n";
	long process;
	word at;

	must(call(SIGACTION, SIGSEGV, (long)&action, 0, sizeof(action.held)), "a handler failed:");
	must(call(PIPE, (long)pipes[0], 0, 0, 0), "a pipe failed:");
	must(call(PIPE, (long)pipes[1], 0, 0, 0), "a pipe failed:");
	for (at = 0; at < THREADS; at++) {
		owns[at].self = (word)&owns[at];
		owns[at].seed = (at + 1) << 40;
		numbers[at] = must(start_thread((word)stacks[at] + STACK, &owns[at]),
				   "starting a thread failed:");
	}
	tell(pipes[0]);

	process = must(copy_process(), "copying the process failed:");
	if (!process) {
		for (at = 0; at < ROUNDS; at++) {
			stop_all();
			let_all_go();
		}
		leave(ANSWER);
	}
	copy_until(process);
	two_after_another();

	done = 1;
	for (at = 0; at < THREADS; at++) {
		while (!__atomic_load_n(&owns[at].gone, __ATOMIC_ACQUIRE))
			call(FUTEX, (long)&owns[at].gone, WAIT_OWN, 0, 0);
		if (!owns[at].count)
			wrong("a thread did nothing:", at, 0);
	}
	call(WRITE, 1, (long)well, sizeof(well) - 1, 0);
	leave(ANSWER);
}

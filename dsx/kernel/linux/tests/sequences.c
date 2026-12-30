// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Restartable sequences, as the kernel's own tests of them (tools/testing/selftests/rseq) use them: a thread that
 * leaves its processor within one, or that gets a signal there, goes on where the sequence says, and never at its
 * end. The thread's code runs in a compartment, and most of its calls end there, so this has each way back.
 *
 * It is the first program of a kernel of its own (rdinit=/sequences), which .github/scripts/kernel/sequences.sh
 * runs. It says how long a call and a switch take with and without an area.
 *
 * - The call takes an area once, says no as Linux does, and takes it back. A copy of the process has it too.
 * - The number in the area is the processor's: after a call that moved the thread, and as it computes and another
 *   thread moves it.
 * - A sequence without an end is left: by a signal, whose handler finds the place, by a move to another processor,
 *   by another thread on the same one, and by membarrier. All of the thread's other registers are as they were.
 * - Many more threads than processors count for each processor without a lock, while others move them, stop them
 *   by signals and change the memory of the program. No count is lost.
 * - A sequence whose place to go on lacks the program's mark ends the program.
 *
 * It uses no library (cost.c says how it is built). It powers off when all is as it should be, and ends with
 * status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;

#define MOST 64			/* processors */
#define COUNTERS 32		/* threads that count */
#define COUNTS 20000		/* of each */
#define MOVES 200
#define TURNS 20000		/* that are timed */
#define SECOND 1000000000L
#define MILLISECOND 1000000L
#define LATE (5 * SECOND)
#define STACK 65536
#define SIGUSR1 10
#define SIGSEGV 11
#define SIGCHLD 17
#define SHARED 0x01		/* MAP_SHARED */
#define OWN 0x02		/* MAP_PRIVATE */
#define ANONYMOUS 0x20
#define READ_WRITE 3
/* CLONE_VM, FS, FILES, SIGHAND, THREAD and SYSVSEM. */
#define THREAD (0x100 | 0x200 | 0x400 | 0x800 | 0x10000 | 0x40000)
#define FUTEX_WAIT 0
#define FUTEX_WAKE 1
#define EPERM 1
#define EBUSY 16
#define EINVAL 22
#define UNREGISTER 1
#define BARRIER 0x80		/* MEMBARRIER_CMD_PRIVATE_EXPEDITED_RSEQ */
#define BARRIER_ASKED 0x100	/* and the one that registers it */
#define SIGACTION_LENGTH 8

/* struct rseq, as it was at first: all of it that is asked for. */
struct area {
	volatile unsigned int start, number;
	volatile word sequence;
	unsigned int flags;
	volatile unsigned int node, own;
	unsigned int rest;
} __attribute__((aligned(32)));

/* What a thread counts for one processor, on a line of its own. */
struct count {
	volatile word value;
	word rest[7];
};

struct action {
	void (*handler)(int, void *, void *);
	word flags;
	void (*restorer)(void);
	word mask;
};

long starts(long flags, word *stack);
void returns(void);

/*
 * long counts(struct area *area, struct count *counts, word turns)
 *
 * Adds one to the count of the processor that the thread is on, in a sequence that goes round `turns` times between
 * its look at the count and the write. 0 when it did, 1 when it was broken off, and 2 when it was and another
 * register of the thread's is not what it was. counts_from and counts_to are where the sequence begins and ends,
 * and counts_left is where it goes on when it is broken off.
 *
 * unmarked is a sequence that never runs, whose place to go on has no mark before it.
 */
long counts(struct area *area, struct count *counts, word turns);
extern const char counts_from[], counts_to[], counts_left[], unmarked[];

#if defined(__x86_64__)

#define MARK 0x53053053
#define PLACE 16		/* of the program counter among the words of the registers in a handler's context */
#define REGISTERS 5		/* and from which word of that on they are */
#define RESTORER 0x04000000UL

enum { WRITE = 1, MMAP = 9, MUNMAP = 11, SIGACTION = 13, YIELD = 24, GETPPID = 110, WAIT = 61, REBOOT = 169,
       GETTID = 186, FUTEX = 202, SETAFFINITY = 203, GETAFFINITY = 204, CLOCK_GETTIME = 228, EXIT_ALL = 231, EXIT = 60,
       TGKILL = 234, GETPID = 39, GETCPU = 309, MEMBARRIER = 324, RSEQ = 334 };

static long call(long number, long a, long b, long c, long d, long e, long f)
{
	register long r10 __asm__("r10") = d;
	register long r8 __asm__("r8") = e;
	register long r9 __asm__("r9") = f;
	long result;

	__asm__ volatile("syscall" : "=a" (result)
			 : "a" (number), "D" (a), "S" (b), "d" (c), "r" (r10), "r" (r8), "r" (r9)
			 : "rcx", "r11", "memory");
	return result;
}

__asm__(
"	.text\n"
"	.globl _start\n"
"_start:	xorl %ebp, %ebp\n"
"	andq $-16, %rsp\n"
"	call begin\n"
"	ud2\n"
"	.globl starts\n"
"starts:	xorl %edx, %edx\n"
"	xorl %r10d, %r10d\n"
"	xorl %r8d, %r8d\n"
"	movl $56, %eax\n"
"	syscall\n"
"	testq %rax, %rax\n"
"	jnz 1f\n"
"	testq %rsi, %rsi\n"
"	jz 1f\n"
"	popq %rax\n"
"	popq %rdi\n"
"	call *%rax\n"
"	ud2\n"
"1:	ret\n");

__asm__(
"	.text\n"
"	.globl returns\n"
"returns:	movl $15, %eax\n"
"	syscall\n"
"	ud2\n"
"	.globl counts, counts_from, counts_to, counts_left, unmarked\n"
"counts:	pushq %rbx\n"
"	pushq %r12\n"
"	pushq %r15\n"
"	movq %rdi, %rbx\n"
"	movq %rsp, %r12\n"
"	leaq (%rsi,%rdx), %r15\n"
"	movq %rdx, %r10\n"
"	movl (%rdi), %ecx\n"
"	leaq sequence(%rip), %rax\n"
"	movq %rax, 8(%rdi)\n"
"counts_from:	cmpl %ecx, 4(%rdi)\n"
"	jne counts_left\n"
"	movq %rcx, %r8\n"
"	shlq $6, %r8\n"
"	addq %rsi, %r8\n"
"	movq (%r8), %rax\n"
"	addq $1, %rax\n"
"1:	testq %rdx, %rdx\n"
"	jz 2f\n"
"	subq $1, %rdx\n"
"	jmp 1b\n"
"2:	movq %rax, (%r8)\n"
"counts_to:	movq $0, 8(%rdi)\n"
"	xorl %eax, %eax\n"
"	jmp 3f\n"
"	.byte 0x0f, 0xb9, 0x3d\n"
"	.long 0x53053053\n"
"counts_left:	movl $1, %eax\n"
"3:	addq %rsi, %r10\n"
"	cmpq %r10, %r15\n"
"	jne 4f\n"
"	cmpq %rdi, %rbx\n"
"	jne 4f\n"
"	cmpq %rsp, %r12\n"
"	je 5f\n"
"4:	movl $2, %eax\n"
"	movq %r12, %rsp\n"
"5:	popq %r15\n"
"	popq %r12\n"
"	popq %rbx\n"
"	ret\n"
"	.section .rodata\n"
"	.balign 32\n"
"sequence:	.long 0, 0\n"
"	.quad counts_from, counts_to - counts_from, counts_left\n"
"unmarked:	.long 0, 0\n"
"	.quad counts_from, 1, counts_from + 4\n"
"	.text\n");

#elif defined(__aarch64__)

#define MARK 0xd428bc00
#define PLACE 33		/* behind the address of the fault, 31 registers and the stack pointer */
#define REGISTERS 22
#define RESTORER 0x04000000UL

enum { SETAFFINITY = 122, GETAFFINITY = 123, YIELD = 124, TGKILL = 131, SIGACTION = 134, REBOOT = 142, WRITE = 64,
       EXIT = 93, EXIT_ALL = 94, FUTEX = 98, CLOCK_GETTIME = 113, GETCPU = 168, GETPID = 172, GETPPID = 173,
       GETTID = 178, MUNMAP = 215, MMAP = 222, WAIT = 260, MEMBARRIER = 283, RSEQ = 293 };

static long call(long number, long a, long b, long c, long d, long e, long f)
{
	register long x8 __asm__("x8") = number;
	register long x0 __asm__("x0") = a;
	register long x1 __asm__("x1") = b;
	register long x2 __asm__("x2") = c;
	register long x3 __asm__("x3") = d;
	register long x4 __asm__("x4") = e;
	register long x5 __asm__("x5") = f;

	__asm__ volatile("svc #0" : "+r" (x0)
			 : "r" (x8), "r" (x1), "r" (x2), "r" (x3), "r" (x4), "r" (x5) : "memory");
	return x0;
}

__asm__(
"	.text\n"
"	.globl _start\n"
"_start:	mov x29, #0\n"
"	bl begin\n"
"	brk #1\n"
"	.globl starts\n"
"starts:	mov x9, x1\n"
"	mov x2, #0\n"
"	mov x3, #0\n"
"	mov x4, #0\n"
"	mov x8, #220\n"
"	svc #0\n"
"	cbnz x0, 1f\n"
"	cbz x9, 1f\n"
"	ldp x9, x0, [sp], #16\n"
"	blr x9\n"
"	brk #1\n"
"1:	ret\n");

__asm__(
"	.text\n"
"	.globl returns\n"
"returns:	mov x8, #139\n"
"	svc #0\n"
"	brk #1\n"
"	.globl counts, counts_from, counts_to, counts_left, unmarked\n"
"counts:	stp x19, x20, [sp, #-32]!\n"
"	str x21, [sp, #16]\n"
"	mov x19, x0\n"
"	mov x20, sp\n"
"	add x21, x1, x2\n"
"	mov x10, x2\n"
"	ldr w4, [x0]\n"
"	adrp x5, sequence\n"
"	add x5, x5, :lo12:sequence\n"
"	str x5, [x0, #8]\n"
"counts_from:	ldr w6, [x0, #4]\n"
"	cmp w6, w4\n"
"	b.ne counts_left\n"
"	add x7, x1, x4, lsl #6\n"
"	ldr x8, [x7]\n"
"	add x8, x8, #1\n"
"1:	cbz x2, 2f\n"
"	sub x2, x2, #1\n"
"	b 1b\n"
"2:	str x8, [x7]\n"
"counts_to:	str xzr, [x0, #8]\n"
"	mov x3, #0\n"
"	b 3f\n"
"	.inst 0xd428bc00\n"
"counts_left:	mov x3, #1\n"
"3:	add x10, x10, x1\n"
"	mov x9, sp\n"
"	cmp x10, x21\n"
"	ccmp x0, x19, #0, eq\n"
"	ccmp x9, x20, #0, eq\n"
"	b.eq 5f\n"
"	mov x3, #2\n"
"	mov sp, x20\n"
"5:	mov x0, x3\n"
"	ldr x21, [sp, #16]\n"
"	ldp x19, x20, [sp], #32\n"
"	ret\n"
"	.section .rodata\n"
"	.balign 32\n"
"sequence:	.long 0, 0\n"
"	.quad counts_from, counts_to - counts_from, counts_left\n"
"unmarked:	.long 0, 0\n"
"	.quad counts_from, 4, counts_from + 8\n"
"	.text\n");

#else
#error "this processor has no calls here"
#endif

/* What the threads of this program share. */
struct shared {
	volatile int never, begun, ended, over, number, ball;
	volatile long left, wrong, broken, signals, found;
	struct count count[MOST];
	struct area areas[COUNTERS + 4];
	int threads[COUNTERS];
};

static struct shared *shared;
static int processors;

static word length_of(const char *text)
{
	word length = 0;

	while (text[length])
		length++;
	return length;
}

static void say(const char *text)
{
	call(WRITE, 1, (long)text, (long)length_of(text), 0, 0, 0);
}

static void say_number(const char *before, long number, const char *behind)
{
	char digits[24];
	word at = sizeof(digits) - 1;

	digits[at] = 0;
	do
		digits[--at] = (char)('0' + number % 10);
	while (number /= 10);
	say(before);
	say(digits + at);
	say(behind);
}

static void fail(const char *what)
{
	say("sequences: failed: ");
	say(what);
	say("\n");
	for (;;)
		call(EXIT_ALL, 1, 0, 0, 0, 0, 0);
}

static long now(void)
{
	long time[2] = { 0, 0 };

	if (call(CLOCK_GETTIME, 1, (long)time, 0, 0, 0, 0))
		fail("the clock");
	return time[0] * SECOND + time[1];
}

static void sleeps(long time)
{
	long most[2] = { time / SECOND, time % SECOND };

	call(FUTEX, (long)&shared->never, FUTEX_WAIT, 0, (long)most, 0, 0);
}

static void *memory(long length, long flags)
{
	long at = call(MMAP, 0, length, READ_WRITE, flags | ANONYMOUS, -1, 0);

	if (at < 0 && at > -4096)
		fail("no memory");
	return (void *)at;
}

static void thread(void (*code)(long), long argument)
{
	word *stack = (word *)((char *)memory(STACK, OWN) + STACK) - 2;

	stack[0] = (word)code;
	stack[1] = (word)argument;
	if (starts(THREAD, stack) <= 0)
		fail("no thread");
}

static long child(void)
{
	long made = starts(SIGCHLD, 0);

	if (made < 0)
		fail("no program");
	return made;
}

static int bits(word mask)
{
	int count = 0;

	for (; mask; mask &= mask - 1)
		count++;
	return count;
}


static void ends(void)
{
	for (;;)
		call(EXIT, 0, 0, 0, 0, 0, 0);
}

static void runs_on(long thread, word mask)
{
	if (call(SETAFFINITY, thread, sizeof(mask), (long)&mask, 0, 0, 0))
		fail("a thread did not go to its processor");
}

static long takes(struct area *area)
{
	area->number = -1;
	return call(RSEQ, (long)area, sizeof(*area), 0, MARK, 0, 0);
}

static void has(struct area *area)
{
	if (takes(area))
		fail("a thread has no area");
}

/* Waits until `*word` is `value`, asleep. */
static void waits(volatile int *word, int value, const char *what)
{
	long begun = now();

	while (__atomic_load_n(word, __ATOMIC_SEQ_CST) != value) {
		if (now() - begun > LATE)
			fail(what);
		sleeps(MILLISECOND / 10);
	}
}

/* The number that the kernel says, which the area has to have too while the thread stays on one processor. */
static int processor(void)
{
	unsigned int number = -1;

	if (call(GETCPU, (long)&number, 0, 0, 0, 0, 0))
		fail("getcpu");
	return number;
}

static void one_area(void)
{
	struct area *area = &shared->areas[0], *other = &shared->areas[1];
	const long length = sizeof(*area);
	int at, status = 0;
	long made;

	if (takes(area) || area->number != area->start || area->number >= (unsigned int)processors)
		fail("the area has no number after the call that gives it");
	if (area->own >= (unsigned int)processors)
		fail("the thread's number among those of its program that run is too high");
	if (call(RSEQ, (long)area, length, 0, MARK, 0, 0) != -EBUSY ||
	    call(RSEQ, (long)other, length, 0, MARK, 0, 0) != -EINVAL ||
	    call(RSEQ, (long)area, length, 0, MARK + 1, 0, 0) != -EPERM ||
	    call(RSEQ, (long)area, length, UNREGISTER, MARK + 1, 0, 0) != -EPERM ||
	    call(RSEQ, (long)other, length, UNREGISTER, MARK, 0, 0) != -EINVAL)
		fail("a second area, or a wrong mark, was taken");
	for (at = 0; at < processors * 8; at++) {
		runs_on(0, 1UL << at % processors);
		if (area->number != (unsigned int)(at % processors) || area->start != area->number ||
		    processor() != at % processors)
			fail("the number is not the processor's that the thread went to");
	}
	made = child();
	if (!made) {
		/* The pages are the maker's until one of them writes there. */
		for (at = 0; at < processors; at++) {
			runs_on(0, 1UL << at);
			if (area->number != (unsigned int)at)
				call(EXIT_ALL, 1, 0, 0, 0, 0, 0);
		}
		call(EXIT_ALL, call(RSEQ, (long)area, length, UNREGISTER, MARK, 0, 0) ? 2 : 0, 0, 0, 0, 0, 0);
	}
	if (call(WAIT, made, (long)&status, 0, 0, 0, 0) != made || status)
		fail("a copy of the process has not its area");
	if (call(RSEQ, (long)area, length, UNREGISTER, MARK, 0, 0) || area->number != (unsigned int)-1 || area->start)
		fail("the area was not given back");
	runs_on(0, (processors < MOST ? 1UL << processors : 0) - 1);
}

/* A thread that asks the kernel for nothing sees where it is. */
static void looks(long which)
{
	struct area *area = &shared->areas[which];

	has(area);
	shared->threads[which] = call(GETTID, 0, 0, 0, 0, 0, 0);
	__atomic_add_fetch(&shared->begun, 1, __ATOMIC_SEQ_CST);
	while (!shared->over)
		shared->number = area->number;
	__atomic_add_fetch(&shared->ended, 1, __ATOMIC_SEQ_CST);
	ends();
}

static void begins(void)
{
	shared->begun = 0;
	shared->ended = 0;
	shared->over = 0;
	shared->left = 0;
	shared->broken = 0;
	shared->wrong = 0;
	shared->number = -1;
}

static void moved_while_it_computes(void)
{
	int at;

	begins();
	thread(looks, 0);
	waits(&shared->begun, 1, "a thread did not begin");
	for (at = 0; at < MOVES; at++) {
		runs_on(shared->threads[0], 1UL << at % processors);
		waits(&shared->number, at % processors, "a thread that computes was moved and is not told of it");
	}
	shared->over = 1;
	waits(&shared->ended, 1, "a thread did not end");
}

/* It goes round in a sequence that has no end, and says each time that it left it. */
static void goes_round(long which)
{
	struct area *area = &shared->areas[which];

	has(area);
	shared->threads[which] = call(GETTID, 0, 0, 0, 0, 0, 0);
	__atomic_add_fetch(&shared->begun, 1, __ATOMIC_SEQ_CST);
	while (!shared->over) {
		long how = counts(area, shared->count, ~0UL);

		if (how != 1)
			shared->wrong = 1;
		__atomic_add_fetch(&shared->left, 1, __ATOMIC_SEQ_CST);
	}
	__atomic_add_fetch(&shared->ended, 1, __ATOMIC_SEQ_CST);
	ends();
}

/* What the program did when the signal came is in the context: never within a sequence. */
static void hears(int signal, void *info, void *context)
{
	word place = ((word *)context)[REGISTERS + PLACE];

	(void)signal;
	(void)info;
	__atomic_add_fetch(&shared->signals, 1, __ATOMIC_SEQ_CST);
	if (place == (word)counts_left)
		__atomic_add_fetch(&shared->found, 1, __ATOMIC_SEQ_CST);
	else if (place >= (word)counts_from && place < (word)counts_to)
		shared->wrong = 1;
}

static void hears_signals(void)
{
	struct action action = { hears, 0x4 | RESTORER, returns, 0 };	/* SA_SIGINFO */

	if (call(SIGACTION, SIGUSR1, (long)&action, 0, SIGACTION_LENGTH, 0, 0))
		fail("no handler");
}

/* It runs on the processor of the thread that goes round, which has to share it. */
static void shares(long which)
{
	(void)which;
	runs_on(0, 1);
	while (!shared->over)
		__atomic_add_fetch(&shared->broken, 1, __ATOMIC_RELAXED);
	__atomic_add_fetch(&shared->ended, 1, __ATOMIC_SEQ_CST);
	ends();
}

enum { BY_SIGNAL, BY_MOVE, BY_BARRIER, BY_ANOTHER, WAYS };
static const char *const ways[WAYS] = { "a signal", "a move", "membarrier", "another thread" };

static void left_by(int way)
{
	int at, own = processors > 1 ? 1 : 0;
	long before, begun, longest = 0;

	begins();
	shared->found = 0;
	thread(goes_round, 0);
	waits(&shared->begun, 1, "a thread did not begin");
	/* This one is elsewhere, or it takes the thread's processor itself. */
	runs_on(shared->threads[0], 1);
	runs_on(0, 1UL << own);
	if (way == BY_ANOTHER)
		thread(shares, 1);
	for (at = 0; at < MOVES; at++) {
		if (way == BY_ANOTHER && at == 20)
			break;
		/* It is within the sequence for nearly all of its time. */
		sleeps(MILLISECOND / 5);
		before = shared->left;
		begun = now();
		if (way == BY_SIGNAL)
			call(TGKILL, call(GETPID, 0, 0, 0, 0, 0, 0), shared->threads[0], SIGUSR1, 0, 0, 0);
		else if (way == BY_MOVE)
			runs_on(shared->threads[0], 1UL << (at + 1) % processors);
		else if (way == BY_BARRIER && call(MEMBARRIER, BARRIER, 0, 0, 0, 0, 0))
			fail("membarrier");
		while (shared->left == before) {
			if (now() - begun > LATE) {
				say(ways[way]);
				fail(" did not end a sequence");
			}
			sleeps(MILLISECOND / 100);
		}
		if (now() - begun > longest)
			longest = now() - begun;
	}
	shared->over = 1;
	/* Out of the last one, however that began. */
	for (begun = now(); shared->ended != (way == BY_ANOTHER ? 2 : 1); sleeps(MILLISECOND)) {
		if (now() - begun > LATE)
			fail("a thread did not end");
		call(TGKILL, call(GETPID, 0, 0, 0, 0, 0, 0), shared->threads[0], SIGUSR1, 0, 0, 0);
	}
	if (shared->wrong)
		fail("a sequence was not left as it should be, or a register changed");
	if (way == BY_SIGNAL && !shared->found)
		fail("no signal came within a sequence");
	say("sequences: left by ");
	say(ways[way]);
	say_number(", each within ", longest / 1000, " us\n");
}

static void count_all(long which)
{
	struct area *area = &shared->areas[which];
	word at, went = 0, more = 0, state = which + 1;
	long how;

	has(area);
	shared->threads[which] = call(GETTID, 0, 0, 0, 0, 0, 0);
	__atomic_add_fetch(&shared->begun, 1, __ATOMIC_SEQ_CST);
	while (!shared->over)
		sleeps(MILLISECOND);
	for (at = 0; at < COUNTS; at++) {
		state = state * 6364136223846793005UL + 1442695040888963407UL;
		/* Some are over at once, and some take as long as a tick or two of the kernel. */
		while ((how = counts(area, shared->count, state >> 63 ? state >> 40 & 0x3ff : 0)))
			if (how == 2)
				shared->wrong = 1;
			else
				went++;
		if (at % 4000 == 3999) {
			how = counts(area, shared->count, 1UL << 22);
			if (!how)
				more++;
			else if (how == 2)
				shared->wrong = 1;
			else
				went++;
		}
		if (at % 64 == 0)
			call(YIELD, 0, 0, 0, 0, 0, 0);
		if (at % 256 == 0)
			sleeps(MILLISECOND / 20);
		/* A call that has the program's process do something waits for it at its end, or leaves for that. */
		if (at % 256 == 128)
			call(MUNMAP, (long)memory(65536, OWN), 65536, 0, 0, 0, 0);
		if (area->own >= MOST)
			shared->wrong = 1;
	}
	__atomic_add_fetch(&shared->left, (long)(COUNTS + more), __ATOMIC_SEQ_CST);
	__atomic_add_fetch(&shared->broken, (long)went, __ATOMIC_SEQ_CST);
	__atomic_add_fetch(&shared->ended, 1, __ATOMIC_SEQ_CST);
	/* The others may still send it signals. */
	while (shared->ended != COUNTERS)
		sleeps(MILLISECOND);
	ends();
}

static void none_is_lost(void)
{
	long own = call(GETPID, 0, 0, 0, 0, 0, 0), begun = now();
	word all = (processors < MOST ? 1UL << processors : 0) - 1, sum = 0, state = 7;
	int at;

	begins();
	for (at = 0; at < MOST; at++)
		shared->count[at].value = 0;
	runs_on(0, all);
	for (at = 0; at < COUNTERS; at++)
		thread(count_all, at);
	waits(&shared->begun, COUNTERS, "the threads that count did not begin");
	shared->over = 1;
	while (shared->ended != COUNTERS) {
		int which;

		if (now() - begun > 100 * SECOND)
			fail("the threads that count did not end");
		state = state * 6364136223846793005UL + 1442695040888963407UL;
		which = state >> 32 & (COUNTERS - 1);
		if (shared->ended)
			break;
		switch (state >> 60 & 3) {
		case 0:
			runs_on(shared->threads[which], 1UL << (state >> 40) % processors);
			break;
		case 1:
			runs_on(shared->threads[which], all);
			break;
		case 2:
			call(TGKILL, own, shared->threads[which], SIGUSR1, 0, 0, 0);
			break;
		default:
			/* What the program's process is told of memory waits for no thread that counts. */
			call(MUNMAP, (long)memory(65536, OWN), 65536, 0, 0, 0, 0);
		}
		sleeps(MILLISECOND / 20);
	}
	/* Those that were left on one processor go on wherever there is room. */
	for (at = 0; at < COUNTERS; at++)
		call(SETAFFINITY, shared->threads[at], sizeof(all), (long)&all, 0, 0, 0);
	while (shared->ended != COUNTERS) {
		if (now() - begun > 100 * SECOND)
			fail("the threads that count did not end");
		sleeps(MILLISECOND);
	}
	for (at = 0; at < processors; at++)
		sum += shared->count[at].value;
	say_number("sequences: counted ", (long)sum, "");
	say_number(" of ", shared->left, "");
	say_number(", and began again ", shared->broken, " times\n");
	if (shared->wrong)
		fail("a register changed as a sequence began again, or a thread's number was too high");
	if (sum != (word)shared->left)
		fail("counts were lost");
	if (!shared->broken)
		fail("no sequence was broken off");
}

static void unmarked_ends(void)
{
	struct area *area = &shared->areas[0];
	int status = 0;
	long made = child();

	if (!made) {
		has(area);
		area->sequence = (word)unmarked;
		runs_on(0, 1);
		runs_on(0, processors > 1 ? 2 : 1);
		sleeps(MILLISECOND);
		call(EXIT_ALL, 0, 0, 0, 0, 0, 0);
	}
	if (call(WAIT, made, (long)&status, 0, 0, 0, 0) != made || (status & 0x7f) != SIGSEGV)
		fail("a sequence without the program's mark was taken");
}

/* Has the ball go to and fro with the other thread on the same processor, which switches to it each time. */
static void plays(long which)
{
	/* The first is the maker's. */
	struct area *area = &shared->areas[which + 1];
	int at;

	runs_on(0, 1);
	if (shared->number)
		has(area);
	__atomic_add_fetch(&shared->begun, 1, __ATOMIC_SEQ_CST);
	for (at = 0; at < TURNS; at++) {
		while (__atomic_load_n(&shared->ball, __ATOMIC_SEQ_CST) != which)
			call(FUTEX, (long)&shared->ball, FUTEX_WAIT, !which, 0, 0, 0);
		__atomic_store_n(&shared->ball, !which, __ATOMIC_SEQ_CST);
		call(FUTEX, (long)&shared->ball, FUTEX_WAKE, 1, 0, 0, 0);
	}
	__atomic_add_fetch(&shared->ended, 1, __ATOMIC_SEQ_CST);
	ends();
}

static void say_costs(void)
{
	struct area *area = &shared->areas[0];
	long begun, call_took[2], switch_took[2];
	int with, at;

	for (with = 0; with < 2; with++) {
		if (with)
			has(area);
		begun = now();
		for (at = 0; at < TURNS; at++)
			call(GETPPID, 0, 0, 0, 0, 0, 0);
		call_took[with] = (now() - begun) / TURNS;
		begins();
		shared->ball = 0;
		shared->number = with;
		begun = now();
		thread(plays, 0);
		thread(plays, 1);
		while (shared->ended != 2) {
			if (now() - begun > 60 * SECOND)
				fail("two threads did not hand the ball on");
			sleeps(MILLISECOND);
		}
		switch_took[with] = (now() - begun) / TURNS / 2;
	}
	call(RSEQ, (long)area, sizeof(*area), UNREGISTER, MARK, 0, 0);
	say_number("sequences: a call takes ", call_took[0], " ns");
	say_number(", and with an area ", call_took[1], " ns\n");
	say_number("sequences: a switch to another thread takes ", switch_took[0], " ns");
	say_number(", and with areas ", switch_took[1], " ns\n");
}

void begin(void);
void begin(void)
{
	word mask = 0;
	int way;

	shared = memory(sizeof(struct shared), OWN);
	call(GETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0);
	processors = bits(mask);
	say_number("sequences: ", processors, " processors\n");
	one_area();
	moved_while_it_computes();
	hears_signals();
	if (call(MEMBARRIER, BARRIER_ASKED, 0, 0, 0, 0, 0))
		fail("the program could not ask for membarrier");
	for (way = 0; way < WAYS; way++)
		if (way != BY_MOVE || processors > 1)
			left_by(way);
	none_is_lost();
	unmarked_ends();
	say_costs();
	say("sequences: each one was whole or began again\n");
	call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
	fail("the end");
}

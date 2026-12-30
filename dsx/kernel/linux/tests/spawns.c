// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Thousands of children, one after another, of which each begins, is there and ends as any other. A guest
 * process and its threads begin and end in many steps, on both sides of its compartment, and what goes
 * wrong in one order of them alone is seen once in many children.
 *
 * In each round one child ends at once and one runs this program anew, which ends at once. Either's first
 * instruction is in a page that it has yet to be given, so the processor is on its way to the handler
 * of a page fault while the kernel still has much to say to it.
 *
 * It is the first program of a kernel of its own (rdinit=/spawns), which .github/scripts/kernel/spawns.sh
 * runs.
 *
 * With the argument `kinds` (behind -- on the kernel's command line) it starts as many children of each kind, one
 * kind after another, and says what one took: a copy that ends, a copy that runs this program, and a child that
 * borrows its maker's memory and runs it. A kernel with CONFIG_HOSTED_TEST_SPENT says where each one's time went
 * (arch/hosted/kernel/steps_test.c), so the parts here are as many children as there.
 *
 * It uses no library (cost.c says how it is built). It powers off when all is as it should be, and ends
 * with status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;

#define ROUNDS 3000
/* After how many it says how long they took. */
#define PART 500
#define ENDS 7
#define REAL_TIME 1		/* CLOCK_MONOTONIC */
#define MILLISECOND 1000000L
#define SIGCHLD 17

#if defined(__x86_64__)

enum { WRITE = 1, CLONE = 56, EXECVE = 59, WAIT = 61, REBOOT = 169, CLOCK_GETTIME = 228, EXIT_ALL = 231 };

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
"	movq %rsp, %rdi\n"
"	andq $-16, %rsp\n"
"	call begin\n"
"	ud2\n");

#elif defined(__aarch64__)

enum { WRITE = 64, EXIT_ALL = 94, CLOCK_GETTIME = 113, REBOOT = 142, CLONE = 220, EXECVE = 221, WAIT = 260 };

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
"	mov x0, sp\n"
"	bl begin\n"
"	brk #1\n");

#else
#error "this processor has no calls here"
#endif

static void say(const char *text)
{
	word length = 0;

	while (text[length])
		length++;
	call(WRITE, 1, (long)text, (long)length, 0, 0, 0);
}

static void end(long status)
{
	for (;;)
		call(EXIT_ALL, status, 0, 0, 0, 0, 0);
}

static void fail(const char *what)
{
	say("spawns: failed: ");
	say(what);
	say("\n");
	end(1);
}

/* Writes `number` with its digits. */
static void say_number(word number)
{
	char digits[24];
	word at = sizeof(digits) - 1;

	digits[at] = 0;
	do {
		digits[--at] = (char)('0' + number % 10);
		number /= 10;
	} while (number);
	say(digits + at);
}

static long now(void)
{
	long time[2] = { 0, 0 };

	if (call(CLOCK_GETTIME, REAL_TIME, (long)time, 0, 0, 0, 0))
		fail("a clock");
	return time[0] * 1000 * MILLISECOND + time[1];
}

/* One child, which runs this program anew or not, until it ended. */
static void spawn(int anew)
{
	char *arguments[] = { "+", 0 }, *none = 0;
	int status = -1;
	long made = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);

	if (made == 0) {
		if (anew)
			call(EXECVE, (long)"/spawns", (long)arguments, (long)&none, 0, 0, 0);
		end(anew ? 1 : ENDS);
	}
	if (made < 0)
		fail("no child");
	if (call(WAIT, made, (long)&status, 0, 0, 0, 0) != made)
		fail("a child nobody heard of again");
	if (status != ENDS << 8)
		fail(anew ? "a child that ran a program ended in another way" : "a child ended in another way");
}

/*
 * A child in its maker's memory (CLONE_VM | CLONE_VFORK) that runs the program at `path`. It has the maker's stack too,
 * so nothing here is put there from the call on: the maker goes on where it was once the child runs the program.
 */
static long borrows(const char *path, char **arguments, char **variables)
{
#if defined(__x86_64__)
	register long result __asm__("rax") = CLONE;
	register const char *file __asm__("r12") = path;
	register char **with __asm__("r13") = arguments;
	register char **in __asm__("r14") = variables;

	__asm__ volatile(
		"movl	$0x4111, %%edi\n"	/* and SIGCHLD */
		"xorl	%%esi, %%esi\n"
		"xorl	%%edx, %%edx\n"
		"xorl	%%r10d, %%r10d\n"
		"xorl	%%r8d, %%r8d\n"
		"syscall\n"
		"testq	%%rax, %%rax\n"
		"jnz	1f\n"
		"movl	%[execve], %%eax\n"
		"movq	%%r12, %%rdi\n"
		"movq	%%r13, %%rsi\n"
		"movq	%%r14, %%rdx\n"
		"syscall\n"
		"movl	%[exit], %%eax\n"
		"movl	$1, %%edi\n"
		"syscall\n"
		"1:"
		: "+r" (result)
		: "r" (file), "r" (with), "r" (in), [execve] "i" (EXECVE), [exit] "i" (EXIT_ALL)
		: "rdi", "rsi", "rdx", "r10", "r8", "rcx", "r11", "memory", "cc");
	return result;
#else
	register long result __asm__("x0") = 0x4111;	/* and SIGCHLD */
	register const char *file __asm__("x19") = path;
	register char **with __asm__("x20") = arguments;
	register char **in __asm__("x21") = variables;

	__asm__ volatile(
		"mov	x1, #0\n"
		"mov	x2, #0\n"
		"mov	x3, #0\n"
		"mov	x4, #0\n"
		"mov	x8, %[clone]\n"
		"svc	#0\n"
		"cbnz	x0, 1f\n"
		"mov	x0, x19\n"
		"mov	x1, x20\n"
		"mov	x2, x21\n"
		"mov	x8, %[execve]\n"
		"svc	#0\n"
		"mov	x0, #1\n"
		"mov	x8, %[exit]\n"
		"svc	#0\n"
		"1:"
		: "+r" (result)
		: "r" (file), "r" (with), "r" (in), [clone] "i" (CLONE), [execve] "i" (EXECVE),
		  [exit] "i" (EXIT_ALL)
		: "x1", "x2", "x3", "x4", "x8", "memory", "cc");
	return result;
#endif
}

static void spawn_borrowing(void)
{
	char *arguments[] = { "+", 0 }, *none = 0;
	int status = -1;
	long made = borrows("/spawns", arguments, &none);

	if (made < 0)
		fail("no child that borrows its maker's memory");
	if (call(WAIT, made, (long)&status, 0, 0, 0, 0) != made || status != ENDS << 8)
		fail("a child that borrowed its maker's memory ended in another way");
}

/* How often each kind comes again: the first time is not like the others. */
#define TURNS 3

static void by_kind(void)
{
	static const char *const kinds[] = { "copies", "copies that run a program", "borrowers that run a program" };
	long turn, kind, at;

	for (turn = 0; turn < TURNS; turn++) {
		for (kind = 0; kind < 3; kind++) {
			long began = now();

			for (at = 0; at < PART; at++) {
				if (kind == 2)
					spawn_borrowing();
				else
					spawn((int)kind);
			}
			say("spawns: ");
			say(kinds[kind]);
			say(": ");
			say_number((word)((now() - began) / PART / 1000));
			say(" us each\n");
		}
	}
}

void begin(const word *stack);
void begin(const word *stack)
{
	long round, began;

	/* How many arguments there are, and then where each is. A child's run has this one. */
	if (stack[0] && *(const char *)stack[1] == '+')
		end(ENDS);
	if (stack[0] > 1 && *(const char *)stack[2] == 'k') {
		by_kind();
		call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
		end(1);
	}
	began = now();
	for (round = 1; round <= ROUNDS; round++) {
		spawn(0);
		spawn(1);
		if (round % PART == 0) {
			say("spawns: ");
			say_number((word)round);
			say(" rounds in ");
			say_number((word)((now() - began) / MILLISECOND));
			say(" ms\n");
		}
	}
	say("spawns: each child began and ended as any other\n");
	call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
	end(1);
}

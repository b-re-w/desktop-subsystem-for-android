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

void begin(const word *stack);
void begin(const word *stack)
{
	long round, began;

	/* How many arguments there are, and then where each is. A child's run has this one. */
	if (stack[0] && *(const char *)stack[1] == '+')
		end(ENDS);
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

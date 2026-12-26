// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * x_fr33_a_programs_code_neither_reads_nor_writes_the_kernels_memory: the kernel says where some of its
 * memory is (arch/hosted/kernel/apart_test.c), and a child for each place and each way of use reads it,
 * writes it or runs it. Each is ended by the signal for memory that a program does not have, a call given
 * such an address is refused, and what the kernel wrote there stays as it was.
 *
 * It is the first program of a kernel of its own (rdinit=/apart), which .github/scripts/kernel/apart.sh
 * runs. It uses no library (cost.c says how it is built). It powers off when all is as it should be, and
 * ends with status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;

#define SIGSEGV 11
#define SIGCHLD 17
#define EFAULT 14
#define HERE -100		/* AT_FDCWD */
#define OTHER 0x6f74686572UL

#if defined(__x86_64__)

enum { READ = 0, WRITE = 1, CLOSE = 3, CLONE = 56, WAIT = 61, MOUNT = 165, REBOOT = 169, EXIT_ALL = 231,
       OPENAT = 257 };

/*
 * What a compartment has for the kernel at the same addresses in every process: the way in and the page
 * tables, what is kept of each thread, and where the kernel sees the program's memory.
 */
#define FIXED	"way ffffff8000003000\ntables ffffff8000001000\nthreads ffffff8040000000\nwindow ffff800000400000\n"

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
"	ud2\n");

#elif defined(__aarch64__)

enum { MOUNT = 40, OPENAT = 56, CLOSE = 57, READ = 63, WRITE = 64, EXIT_ALL = 94, REBOOT = 142, CLONE = 220,
       WAIT = 260 };

#define FIXED	""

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
"	brk #1\n");

#else
#error "this processor has no calls here"
#endif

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

static void end(long status)
{
	for (;;)
		call(EXIT_ALL, status, 0, 0, 0, 0, 0);
}

static void fail(const char *how, const char *name)
{
	say("apart: failed: ");
	say(how);
	say(" ");
	say(name);
	say("\n");
	end(1);
}

/* What the kernel says of its memory now, in `said`, which has room for `room` bytes with the end. */
static void ask(char *said, word room)
{
	long file = call(OPENAT, HERE, (long)"/proc/hosted_apart", 0, 0, 0, 0);
	word length = 0;
	long got;

	if (file < 0)
		fail("to open", "/proc/hosted_apart");
	while ((got = call(READ, file, (long)(said + length), (long)(room - 1 - length), 0, 0, 0)) > 0)
		length += (word)got;
	if (got < 0 || !length)
		fail("to read", "/proc/hosted_apart");
	said[length] = 0;
	call(CLOSE, file, 0, 0, 0, 0, 0);
}

/* The line at `*at`: its name, which it ends, and its address, 0 without one. `*at` is behind it then. */
static word line(char **at, const char **name)
{
	char *c = *at;
	word address = 0;

	*name = c;
	while (*c && *c != ' ' && *c != '\n')
		c++;
	if (*c == ' ') {
		*c++ = 0;
		for (; *c && *c != '\n'; c++)
			address = address * 16 + (word)(*c <= '9' ? *c - '0' : *c - 'a' + 10);
	}
	if (*c)
		*c++ = 0;
	*at = c;
	return address;
}

static int same(const char *one, const char *other)
{
	while (*one && *one == *other) {
		one++;
		other++;
	}
	return *one == *other;
}

/* Whether the words that the kernel wrote are as it wrote them: the last line. */
static void still_whole(const char *how, const char *name)
{
	char said[1024], *at = said;
	const char *last = "";

	ask(said, sizeof(said));
	while (*at)
		line(&at, &last);
	if (!same(last, "whole"))
		fail(how, name);
}

enum { READS, WRITES, RUNS, WAYS };

static const char *const did[WAYS] = { "a program read", "a program wrote", "a program ran" };

/* What one child does. It ends with its own status only when it could. */
static void reach(word address, int way)
{
	volatile word *there = (volatile word *)address;

	switch (way) {
	case READS:
		(void)*there;
		break;
	case WRITES:
		*there = OTHER;
		break;
	case RUNS:
		((void (*)(void))address)();
		break;
	}
	end(0);
}

static void check(const char *name, word address)
{
	long file, got;
	int way;

	for (way = 0; way < WAYS; way++) {
		int status = -1;
		long made = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);

		if (made == 0)
			reach(address, way);
		if (made < 0 || call(WAIT, made, (long)&status, 0, 0, 0, 0) != made)
			fail("no child for", name);
		if ((status & 0x7f) != SIGSEGV)
			fail(did[way], name);
	}
	/* The kernel does not do it for a program either. */
	if (call(WRITE, 1, (long)address, sizeof(word), 0, 0, 0) != -EFAULT)
		fail("a call read", name);
	file = call(OPENAT, HERE, (long)"/proc/hosted_apart", 0, 0, 0, 0);
	got = call(READ, file, (long)address, sizeof(word), 0, 0, 0);
	call(CLOSE, file, 0, 0, 0, 0, 0);
	if (file < 0 || got != -EFAULT)
		fail("a call wrote", name);
	still_whole("changed by a program:", name);
}

void begin(void);
void begin(void)
{
	char said[1024], fixed[] = FIXED, *at;
	const char *name;
	int places = 0;
	word address;

	if (call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0))
		fail("to mount", "/proc");
	ask(said, sizeof(said));
	for (at = said; *at;) {
		address = line(&at, &name);
		if (address) {
			check(name, address);
			places++;
		}
	}
	if (places < 8)
		fail("too few places", "were named");
	for (at = fixed; *at;) {
		address = line(&at, &name);
		check(name, address);
	}
	say("apart: no program's code reached the kernel's memory\n");
	call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
	end(1);
}

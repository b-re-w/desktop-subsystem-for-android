// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Whether the kernel puts a program's memory where the program asks for it, and where Linux on the
 * same processor puts it.
 *
 * On x86-64, memory asked for with MAP_32BIT is between 1 and 2 GiB: the program's own, shared, and a
 * memfd's, whose code is written through a second mapping elsewhere and run there, as Android's
 * translator of ARM apps does. It is so until that gigabyte is full, around a mapping that has its
 * fixed place in the middle of it, and then there is none, while other memory still has a place.
 *
 * It uses no library, so the same file runs as a check of the kernel's first program and in a
 * guest that is up, as an ordinary user:
 *
 *   clang --target=x86_64-linux-gnu -O2 -ffreestanding -fno-stack-protector -nostdlib -static \
 *     -fuse-ld=lld -o places places.c
 *   ./places      status 7 when every place is right
 */

typedef unsigned long word;

#define PAGE 4096UL
#define ANSWER 7
#define ENOMEM 12

#define PROT_READ 1
#define PROT_WRITE 2
#define PROT_EXEC 4
#define MAP_SHARED 1
#define MAP_PRIVATE 2
#define MAP_FIXED 0x10
#define MAP_ANONYMOUS 0x20
#define MAP_OWN (MAP_PRIVATE | MAP_ANONYMOUS)
#define MREMAP_MAYMOVE 1

#if defined(__x86_64__)

enum { WRITE = 1, MMAP = 9, MUNMAP = 11, MREMAP = 25, FTRUNCATE = 77, EXIT_ALL = 231,
       MEMFD_CREATE = 319 };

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

enum { WRITE = 64, EXIT_ALL = 94 };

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

static void leave(long status)
{
	for (;;)
		call(EXIT_ALL, status, 0, 0, 0, 0, 0);
}

/* `value` is what the kernel answered: an address, or an error number negated. */
static void wrong(const char *what, long value)
{
	char digits[] = "0x0000000000000000\n";
	word at;

	for (at = 17; at > 1; at--, value = (long)((word)value >> 4))
		digits[at] = "0123456789abcdef"[value & 15];
	say("places: ");
	say(what);
	say(": ");
	say(digits);
	leave(1);
}

static int refused(long result)
{
	return result < 0 && result >= -4095;
}

/* The kernel's answer, which has to be something it gave. */
static long must(long result, const char *what)
{
	if (refused(result))
		wrong(what, result);
	return result;
}

#if defined(__x86_64__)

#define MAP_32BIT 0x40
#define MAP_ABOVE4G 0x80
#define MAP_NORESERVE 0x4000
#define LOW_START 0x40000000L
#define LOW_END 0x80000000L
#define ABOVE 0x100000000L
#define PIECE 0x1000000L
/* What is in the middle of the gigabyte before it is filled, at no multiple of a piece. */
#define IN_THE_WAY 0x60123000L
/* 1 GiB without the 32 MiB its first mapping may begin in, and without what is left at three ends. */
#define LEAST_PIECES 58
/* mov eax, 42; ret */
#define CODE 0xc30000002ab8UL

static long map(long at, word length, long access, long flags, long file, const char *what)
{
	return must(call(MMAP, at, (long)length, access, flags, file, 0), what);
}

static long low(word length, long access, long flags, long file, const char *what)
{
	long at = map(0, length, access, flags | MAP_32BIT, file, what);

	if (at < LOW_START || at + (long)length > LOW_END)
		wrong(what, at);
	return at;
}

static void runs(long at, const char *what)
{
	int answer = ((int (*)(void))at)();

	if (answer != 42)
		wrong(what, answer);
}

/* A shared mapping that is run, and another of the same pages that is written. */
static void check_code(void)
{
	long file = must(call(MEMFD_CREATE, (long)"places", 0, 0, 0, 0, 0), "a memfd");
	long run, written, own;

	must(call(FTRUNCATE, file, 4 * PAGE, 0, 0, 0, 0), "a memfd's length");
	run = low(4 * PAGE, PROT_READ | PROT_EXEC, MAP_SHARED, file, "a memfd's code below 2 GiB");
	written = map(0, 4 * PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, file, "a memfd to be written");
	if (written < ABOVE)
		wrong("memory without the flag is not above 4 GiB", written);
	*(volatile word *)(written + PAGE) = CODE;
	runs(run + PAGE, "what a memfd's code below 2 GiB answered");
	own = low(PAGE, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_OWN, -1, "the program's own below 2 GiB");
	*(volatile word *)own = CODE;
	runs(own, "what the program's own code below 2 GiB answered");
	low(PAGE, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, "shared memory below 2 GiB");
}

/* A place the program names is taken when it is free and below 2 GiB, and is no more than a wish. */
static void check_named(void)
{
	long at = map(0x50000000, PAGE, PROT_READ, MAP_OWN | MAP_32BIT, -1, "a named place");

	if (at != 0x50000000)
		wrong("a free place that was named was not given", at);
	at = map(0x50000000, PAGE, PROT_READ, MAP_OWN | MAP_32BIT, -1, "a named place in use");
	if (at < LOW_START || at >= LOW_END || at == 0x50000000)
		wrong("in place of a named place in use", at);
	at = map(0x700000000000, PAGE, PROT_READ, MAP_OWN | MAP_32BIT, -1, "a named place too high");
	if (at < LOW_START || at >= LOW_END)
		wrong("in place of a named place above 2 GiB", at);
	at = map(0, PAGE, PROT_READ, MAP_OWN | MAP_ABOVE4G, -1, "memory above 4 GiB");
	if (at < ABOVE)
		wrong("memory above 4 GiB", at);
}

static void check_full(void)
{
	volatile word *in_the_way = (volatile word *)map(IN_THE_WAY, PAGE, PROT_READ | PROT_WRITE,
							 MAP_OWN | MAP_FIXED, -1, "a fixed place");
	word *grows, *grown;
	long pieces = 0, at, last = 0;

	*in_the_way = ANSWER;
	grows = (word *)low(PAGE, PROT_READ | PROT_WRITE, MAP_OWN, -1, "a page that will grow");
	*grows = ANSWER;
	for (;; pieces++) {
		at = call(MMAP, 0, PIECE, 0, MAP_OWN | MAP_NORESERVE | MAP_32BIT, -1, 0);
		if (at == -ENOMEM)
			break;
		must(at, "a piece of the gigabyte below 2 GiB");
		if (at < LOW_START || at + PIECE > LOW_END ||
		    (at < IN_THE_WAY + (long)PAGE && at + PIECE > IN_THE_WAY))
			wrong("a piece out of its place", at);
		last = at;
	}
	if (pieces < LEAST_PIECES)
		wrong("the pieces of 16 MiB that fit below 2 GiB", pieces);
	if (*in_the_way != ANSWER)
		wrong("the page with a fixed place", (long)*in_the_way);
	at = map(0, PIECE, 0, MAP_OWN | MAP_NORESERVE, -1, "other memory while the gigabyte is full");
	if (at < ABOVE)
		wrong("other memory while the gigabyte is full", at);
	/* It is larger than what is left there, so it moves out, as on any x86-64. */
	grown = (word *)must(call(MREMAP, (long)grows, PAGE, 2 * PIECE, MREMAP_MAYMOVE, 0, 0),
			     "a page below 2 GiB that grows");
	if (*grown != ANSWER)
		wrong("what a page that grew holds", (long)*grown);
	/* What is let go of is given again. */
	must(call(MUNMAP, last, PIECE, 0, 0, 0, 0), "munmap");
	low(PIECE, 0, MAP_OWN | MAP_NORESERVE, -1, "a piece that was let go of");
}

static void check_flags(void)
{
	check_code();
	check_named();
	check_full();
	say("places: code runs below 2 GiB, and memory is there until it is full\n");
}

#else

/* ARM64 has no such flags. */
static void check_flags(void)
{
}

#endif

void begin(word *start);
void begin(word *start)
{
	(void)start;
	check_flags();
	leave(ANSWER);
}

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
 * Then it runs itself again with a stack that has no limit, no random places, and a personality that
 * has what is read made executable. The new program keeps the personality but for that last part.
 * Its memory still grows down on x86-64, and grows up from a quarter of the addresses on ARM64. A
 * personality of 32 bits changes the machine's name on x86-64, and is refused on ARM64.
 *
 * It uses no library, so the same file runs as a check of the kernel's first program and in a
 * guest that is up, as an ordinary user:
 *
 *   clang --target=x86_64-linux-gnu -O2 -ffreestanding -fno-stack-protector -nostdlib -static \
 *     -fuse-ld=lld -o places places.c
 *   ./places      by its path from the root; status 7 when every place is right
 */

typedef unsigned long word;

#define PAGE 4096UL
#define ANSWER 7
#define ENOMEM 12
#define EINVAL 22
#define RLIMIT_STACK 3
#define PER_LINUX32 8
#define ADDR_NO_RANDOMIZE 0x0040000
#define READ_IMPLIES_EXEC 0x0400000
#define ASK 0xffffffffL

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

enum { READ = 0, WRITE = 1, MMAP = 9, MUNMAP = 11, MREMAP = 25, EXECVE = 59, UNAME = 63, FTRUNCATE = 77,
       PERSONALITY = 135, EXIT_ALL = 231, OPENAT = 257, PRLIMIT = 302, MEMFD_CREATE = 319 };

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

enum { WRITE = 64, PERSONALITY = 92, EXIT_ALL = 94, EXECVE = 221, MMAP = 222, PRLIMIT = 261 };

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

#if defined(__x86_64__)

/* The number that a line of the maps has at `text`, and where it ends. */
static const char *address(const char *text, word *value)
{
	for (*value = 0;; text++) {
		if (*text >= '0' && *text <= '9')
			*value = *value << 4 | (word)(*text - '0');
		else if (*text >= 'a' && *text <= 'f')
			*value = *value << 4 | (word)(*text - 'a' + 10);
		else
			return text;
	}
}

/* What this program has between 1 and 2 GiB, for whoever reads why a check failed. */
static void say_low_maps(void)
{
	static char line[512];
	long file = call(OPENAT, -100, (long)"/proc/self/maps", 0, 0, 0, 0);
	word length = 0, from, to;

	if (file < 0) {
		say("places: /proc/self/maps cannot be read\n");
		return;
	}
	say("places: what is between 1 and 2 GiB:\n");
	while (call(READ, file, (long)(line + length), 1, 0, 0, 0) == 1) {
		/* The end of a line that is too long is left out. */
		if (line[length] != '\n') {
			length += length < sizeof(line) - 2;
			continue;
		}
		line[length + 1] = 0;
		length = 0;
		address(address(line, &from) + 1, &to);
		if (from < 0x80000000 && to > 0x40000000)
			say(line);
	}
}

#else

static void say_low_maps(void)
{
}

#endif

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
	say_low_maps();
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

static long map(long at, word length, long access, long flags, long file, const char *what)
{
	return must(call(MMAP, at, (long)length, access, flags, file, 0), what);
}

/* Where two pages go that name no place, one after the other. */
static long two_pages(long *second)
{
	long first = map(0, PAGE, PROT_READ, MAP_OWN, -1, "a page");

	/* Of another kind, so that it is not one mapping with the first. */
	*second = map(0, PAGE, PROT_READ | PROT_WRITE, MAP_OWN, -1, "another page");
	return first;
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
/*
 * How many pieces fit at least, on any x86-64 Linux. Where a search begins is random in the first
 * 32 MiB, so those are not counted. The page that check_named() has at 0x50000000 and the one in the
 * way cut the rest into 224, 257 and 510 MiB. A piece is of whole huge pages, so it is aligned to
 * one, and in a program whose memory grows down the kernel leaves 2 MiB free before it: it takes
 * 18 MiB at most. No more fit once less than 16 MiB is left at an end, so there are more than
 * (224 - 16) / 18, (257 - 16) / 18 and (510 - 16) / 18 of them: 12, 14 and 28.
 */
#define LEAST_PIECES (12 + 14 + 28)
/* mov eax, 42; ret */
#define CODE 0xc30000002ab8UL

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
	long pieces = 0, at, highest = 0;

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
		if (at > highest)
			highest = at;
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
	/* What is let go of is given again: the highest, wherever the search begins. */
	must(call(MUNMAP, highest, PIECE, 0, 0, 0, 0), "munmap");
	low(PIECE, 0, MAP_OWN | MAP_NORESERVE, -1, "a piece that was let go of");
}

static void check_flags(void)
{
	check_code();
	check_named();
	check_full();
	say("places: code runs below 2 GiB, and memory is there until it is full\n");
}

/* The personality the next program is to have. */
static long next_personality(void)
{
	return PER_LINUX32 | ADDR_NO_RANDOMIZE;
}

static void check_layout(void)
{
	static struct { char part[6][65]; } name;
	const char *machine = name.part[4], *wanted = "i686";
	long second, first = two_pages(&second);

	if (first < ABOVE || second >= first)
		wrong("memory does not grow down when the stack has no limit", second);
	must(call(UNAME, (long)&name, 0, 0, 0, 0, 0), "uname");
	while (*wanted && *machine == *wanted)
		machine++, wanted++;
	if (*machine != *wanted)
		wrong("the machine's name for a program of 32 bits, from", *machine);
}

#else

/* ARM64 has no such flags. */
static void check_flags(void)
{
}

static long next_personality(void)
{
	long answer = call(PERSONALITY, PER_LINUX32, 0, 0, 0, 0, 0);

	if (answer != -EINVAL)
		wrong("a personality of 32 bits was not refused", answer);
	return ADDR_NO_RANDOMIZE;
}

static void check_layout(void)
{
	long second, first = two_pages(&second);
	word bits = 0;

	if (second <= first)
		wrong("memory does not grow up when the stack has no limit", second);
	/*
	 * The addresses are a power of two, and so is a quarter of them: the highest bit of where the
	 * memory begins has no other near it. A third of them would have the second one below it.
	 */
	while (first >> bits)
		bits++;
	if (first >> (bits - 3) != 4)
		wrong("memory does not begin at a quarter of the addresses", first);
}

#endif

void begin(word *start);
void begin(word *start)
{
	static char again[] = "again", *arguments[3];
	char *path = (char *)start[1];
	word limit[2];
	long wanted;

	/* The program was run again. */
	if (start[0] > 1) {
		wanted = call(PERSONALITY, ASK, 0, 0, 0, 0, 0);
		if (wanted & READ_IMPLIES_EXEC)
			wrong("a new program has what it reads made executable", wanted);
		if (!(wanted & ADDR_NO_RANDOMIZE))
			wrong("a new program lost its personality", wanted);
		check_layout();
		say("places: a new program has its memory where the processor's Linux puts it\n");
		leave(ANSWER);
	}
	check_flags();
	wanted = next_personality();
	must(call(PERSONALITY, wanted | READ_IMPLIES_EXEC, 0, 0, 0, 0, 0), "personality");
	must(call(PRLIMIT, 0, RLIMIT_STACK, 0, (long)limit, 0, 0), "the stack's limit");
	limit[0] = limit[1];
	if (limit[1] != ~0UL)
		wrong("the stack cannot be without a limit", (long)limit[1]);
	must(call(PRLIMIT, 0, RLIMIT_STACK, (long)limit, 0, 0, 0), "a stack without a limit");
	arguments[0] = path;
	arguments[1] = again;
	must(call(EXECVE, (long)path, (long)arguments, 0, 0, 0, 0), "execve");
}

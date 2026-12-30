// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Requests through binder between two programs, as Android's library makes them, and how long they take.
 *
 * It is the first program of a kernel of its own (rdinit=/binder), which .github/scripts/kernel/binder.sh runs, and
 * powers off when all is as it should be. Started as any other program, by root on any Android, it says the same
 * numbers of that one: `binder <empty folder>`, where it has binder's files for as long as it runs.
 *
 * - A request that is answered, with little beside it and with 8 KiB.
 * - The same with both programs on one processor.
 * - A request that nobody answers (TF_ONE_WAY), by itself.
 * - What came with each is what was sent, and each command stands behind the one before.
 * - epoll says which of several pipes have something, with the word that was given for each.
 *
 * It uses no library (cost.c says how it is built).
 */

typedef unsigned long word;
typedef unsigned int half;

/* As the kernel's uapi/linux/android/binder.h and binderfs.h have them. */
enum { BINDER_WRITE_READ = 0xc0306201U, SET_CONTEXT_MGR = 0x40046207U, CTL_ADD = 0xc1086201U };
enum { BC_TRANSACTION = 0x40406300U, BC_REPLY = 0x40406301U, BC_FREE_BUFFER = 0x40086303U,
       BC_INCREFS_DONE = 0x40106308U, BC_ACQUIRE_DONE = 0x40106309U, BC_ENTER_LOOPER = 0x630cU };
enum { BR_TRANSACTION = 0x80407202U, BR_REPLY = 0x80407203U, BR_TRANSACTION_COMPLETE = 0x7206U,
       BR_INCREFS = 0x80107207U, BR_ACQUIRE = 0x80107208U, BR_RELEASE = 0x80107209U, BR_DECREFS = 0x8010720aU,
       BR_NOOP = 0x720cU, BR_SPAWN_LOOPER = 0x720dU, BR_ONEWAY_SPAM_SUSPECT = 0x7213U };
enum { TF_ONE_WAY = 0x01, TF_ACCEPT_FDS = 0x10 };

struct write_read {
	word write_size, write_consumed, write_buffer, read_size, read_consumed, read_buffer;
};

struct about {
	word target, cookie;
	half code, flags;
	int pid;
	half user;
	word size, offsets_size, at, offsets;
};

struct node {
	word at, cookie;
};

struct device {
	char name[256];
	half major, minor;
};

#define ROUNDS 4000
#define FIRST 200		/* rounds before those that count */
#define ALONE 100		/* requests without an answer in a row */
#define BATCHES 40
#define PIPES 5
#define WAITS 400
#define LITTLE 64
#define MUCH 8192
#define ROOM (1 << 20)		/* of each program for what it is sent */
#define SECOND 1000000000L
#define HERE -100		/* AT_FDCWD */
#define DOES 1			/* what is asked: an answer with the same words */
#define COUNTS 2		/* nothing but to be counted */
#define COUNTED 3		/* how many there were since */

#if defined(__x86_64__)

enum { READ = 0, WRITE = 1, CLOSE = 3, MMAP = 9, IOCTL = 16, GETPID = 39, EXIT = 60, WAIT = 61, KILL = 62, UMOUNT = 166,
       MOUNT = 165, REBOOT = 169, SETAFFINITY = 203, CLOCK_GETTIME = 228, EXIT_ALL = 231, EPOLL_CTL = 233,
       OPENAT = 257, EPOLL_PWAIT = 281, EPOLL_CREATE = 291, PIPE = 293, MAKE = 56 };

/* As the processor's Linux has it: without room between the two. */
struct event {
	half events;
	word data;
} __attribute__((packed));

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

enum { EPOLL_CREATE = 20, EPOLL_CTL = 21, EPOLL_PWAIT = 22, IOCTL = 29, UMOUNT = 39, MOUNT = 40, OPENAT = 56, CLOSE = 57,
       PIPE = 59, READ = 63, WRITE = 64, EXIT = 93, EXIT_ALL = 94, CLOCK_GETTIME = 113, SETAFFINITY = 122,
       KILL = 129, REBOOT = 142, GETPID = 172, MAKE = 220, MMAP = 222, WAIT = 260 };

struct event {
	half events;
	word data;
};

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

/* What the compiler may call by itself. */
void *memcpy(void *to, const void *from, word count);
void *memset(void *to, int byte, word count);

void *memcpy(void *to, const void *from, word count)
{
	volatile char *at = to;
	const char *of = from;

	while (count--)
		*at++ = *of++;
	return to;
}

void *memset(void *to, int byte, word count)
{
	volatile char *at = to;

	while (count--)
		*at++ = (char)byte;
	return to;
}

static void say(const char *text)
{
	word length = 0;

	while (text[length])
		length++;
	call(WRITE, 1, (long)text, (long)length, 0, 0, 0);
}

static void say_number(const char *before, long number, const char *behind)
{
	char digits[24];
	word at = sizeof(digits) - 1;

	digits[at] = 0;
	if (number < 0) {
		say(before);
		say("-");
		before = "";
		number = -number;
	}
	do
		digits[--at] = (char)('0' + number % 10);
	while (number /= 10);
	say(before);
	say(digits + at);
	say(behind);
}

static void fail(const char *what, long why)
{
	say("binder: failed: ");
	say(what);
	say_number(" (", why, ")\n");
	for (;;)
		call(EXIT_ALL, 1, 0, 0, 0, 0, 0);
}

static long must(long result, const char *what)
{
	if (result < 0 && result > -4096)
		fail(what, result);
	return result;
}

static long now(void)
{
	long time[2] = { 0, 0 };

	must(call(CLOCK_GETTIME, 1, (long)time, 0, 0, 0, 0), "the clock");
	return time[0] * SECOND + time[1];
}

static void runs_on(word mask)
{
	must(call(SETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0), "a processor");
}

/* A program's way to binder, and what it has yet to say there with its next request. */
struct way {
	int file;
	unsigned int says;
	unsigned char out[256];
	unsigned int heard, read;
	unsigned char in[512] __attribute__((aligned(8)));
};

static struct way way;
static unsigned char sent[MUCH] __attribute__((aligned(8)));

static void puts_in(const void *what, unsigned int length)
{
	if (way.says + length > sizeof(way.out))
		fail("too much to say", way.says);
	memcpy(way.out + way.says, what, length);
	way.says += length;
}

static void command(half what)
{
	puts_in(&what, sizeof(what));
}

/* Says what there is to say, and with `reads` hears what there is to hear, for which it sleeps. */
static void talks(int reads)
{
	struct write_read both = {
		.write_size = way.says,
		.write_buffer = (word)way.out,
		.read_size = reads ? sizeof(way.in) : 0,
		.read_buffer = (word)way.in,
	};

	memset(way.in, 0xa5, sizeof(way.in));
	must(call(IOCTL, way.file, BINDER_WRITE_READ, (long)&both, 0, 0, 0), "a call of binder's");
	if (both.write_consumed != way.says)
		fail("binder left something of what it was told", (long)both.write_consumed);
	if (both.read_consumed > sizeof(way.in) || (reads && !both.read_consumed))
		fail("binder says a wrong length", (long)both.read_consumed);
	way.says = 0;
	way.heard = (unsigned int)both.read_consumed;
	way.read = 0;
}

static void takes(void *to, unsigned int length)
{
	if (way.read + length > way.heard)
		fail("a command of binder's has no end", way.heard);
	memcpy(to, way.in + way.read, length);
	way.read += length;
}

/* The next command that is for the program itself, with the request that is in it. */
static half hears(struct about *about)
{
	struct node node;
	half what;

	for (;;) {
		while (way.read >= way.heard)
			talks(1);
		takes(&what, sizeof(what));
		switch (what) {
		case BR_NOOP:
		case BR_SPAWN_LOOPER:
		case BR_TRANSACTION_COMPLETE:
		case BR_ONEWAY_SPAM_SUSPECT:
			continue;
		case BR_INCREFS:
		case BR_ACQUIRE:
			takes(&node, sizeof(node));
			command(what == BR_INCREFS ? BC_INCREFS_DONE : BC_ACQUIRE_DONE);
			puts_in(&node, sizeof(node));
			continue;
		case BR_RELEASE:
		case BR_DECREFS:
			takes(&node, sizeof(node));
			continue;
		case BR_TRANSACTION:
		case BR_REPLY:
			takes(about, sizeof(*about));
			return what;
		default:
			fail("binder says something else", (long)what);
		}
	}
}

static void sends(half what, half code, half flags, const void *data, unsigned int length)
{
	struct about about;

	memset(&about, 0, sizeof(about));
	about.code = code;
	about.flags = flags;
	about.size = length;
	about.at = (word)data;
	command(what);
	puts_in(&about, sizeof(about));
}

static void done_with(const struct about *about)
{
	command(BC_FREE_BUFFER);
	puts_in(&about->at, sizeof(about->at));
}

/* The words that are looked at: all of a few, and of many some, or this would be what is measured. */
#define EACH(which, length)	for (which = 0; which < (length) / sizeof(word); which += which < 8 ? 1 : 61)

/* The words of round `round`, which are others in each. */
static void fills(unsigned char *at, unsigned int length, word round)
{
	word *words = (word *)at;
	unsigned int which;

	EACH(which, length)
		words[which] = round * 0x9e3779b97f4a7c15UL + which;
}

static void look_at(const struct about *about, unsigned int length, word round)
{
	const word *words = (const word *)about->at;
	unsigned int which;

	if (about->size != length)
		fail("another length came than was sent", (long)about->size);
	EACH(which, length)
		if (words[which] != round * 0x9e3779b97f4a7c15UL + which)
			fail("other words came than were sent", (long)round);
}

/* Opens the file `name` in `folder`, for reading and writing. */
static long file_of(const char *folder, const char *name)
{
	char path[256];
	word at = 0, more = 0;

	while (folder[at] && at < sizeof(path) - 32) {
		path[at] = folder[at];
		at++;
	}
	do
		path[at + more] = name[more];
	while (name[more++]);
	/* O_RDWR and O_CLOEXEC. */
	return call(OPENAT, HERE, (long)path, 02000002, 0, 0, 0);
}

static void opens(const char *folder)
{
	way.says = way.heard = way.read = 0;
	way.file = (int)must(file_of(folder, "/binder"), "no binder in the folder");
	/* PROT_READ, and MAP_PRIVATE with MAP_NORESERVE. */
	must(call(MMAP, 0, ROOM, 1, 0x4002, way.file, 0), "no room for what is sent");
}

/* Binder's files are in `folder` from here on, with one that no other program of the computer has. */
static void makes(const char *folder)
{
	static struct device device = { .name = "binder" };
	long file;

	must(call(MOUNT, (long)"binder", (long)folder, (long)"binder", 0, 0, 0), "binder's files");
	file = must(file_of(folder, "/binder-control"), "nothing to make binder's files with");
	/* EEXIST: the kernel makes some with each such folder. */
	if (call(IOCTL, file, CTL_ADD, (long)&device, 0, 0, 0) != -17)
		say("binder: this kernel had no file of that name by itself\n");
	call(CLOSE, file, 0, 0, 0, 0, 0);
}

static void answers(const char *folder, int ready)
{
	static unsigned char back[MUCH] __attribute__((aligned(8)));
	struct about about;
	word counted = 0;
	int zero = 0;

	opens(folder);
	must(call(IOCTL, way.file, SET_CONTEXT_MGR, (long)&zero, 0, 0, 0), "it is not the one to ask");
	command(BC_ENTER_LOOPER);
	talks(0);
	must(call(WRITE, ready, (long)&zero, 1, 0, 0, 0), "nobody waits for it");
	for (;;) {
		if (hears(&about) != BR_TRANSACTION)
			fail("an answer to nothing", 0);
		if (about.code == COUNTS) {
			counted++;
			done_with(&about);
			continue;
		}
		if (about.code == COUNTED) {
			*(word *)back = counted;
			about.size = sizeof(word);
			counted = 0;
		} else {
			unsigned int which;

			if (about.size > sizeof(back))
				fail("too much is asked", (long)about.size);
			EACH(which, about.size)
				((word *)back)[which] = ((const word *)about.at)[which];
		}
		done_with(&about);
		sends(BC_REPLY, 0, 0, back, (unsigned int)about.size);
		/* As the library does it: it hears that the answer went, and asks for the next one after that. */
		talks(1);
	}
}

static void asks(half code, unsigned int length, word round, struct about *about)
{
	fills(sent, length, round);
	sends(BC_TRANSACTION, code, TF_ACCEPT_FDS, sent, length);
	if (hears(about) != BR_REPLY)
		fail("a request where an answer was to come", 0);
}

static void rounds(const char *what, unsigned int length)
{
	struct about about;
	long began = 0;
	word round;

	for (round = 1; round <= FIRST + ROUNDS; round++) {
		if (round == FIRST + 1)
			began = now();
		asks(DOES, length, round, &about);
		look_at(&about, length, round);
		done_with(&about);
	}
	say_number(what, (now() - began) / ROUNDS, " ns\n");
}

static void without_answers(void)
{
	struct about about;
	long began, took = 0;
	int batch, one;

	for (batch = 0; batch < BATCHES; batch++) {
		began = now();
		for (one = 0; one < ALONE; one++) {
			fills(sent, LITTLE, (word)one);
			sends(BC_TRANSACTION, COUNTS, TF_ONE_WAY, sent, LITTLE);
			/* It hears that the request went, as the library does. */
			talks(1);
			way.read = way.heard;
		}
		took += now() - began;
		/* They come one after another, and not before the one that is answered. */
		for (one = 0;;) {
			asks(COUNTED, sizeof(word), 1, &about);
			one += (int)*(const word *)about.at;
			done_with(&about);
			if (one == ALONE)
				break;
			if (one > ALONE)
				fail("more requests came than were sent", one);
		}
	}
	say_number("binder: a request that nobody answers takes ", took / (BATCHES * ALONE), " ns\n");
}

/* A child writes to one pipe after another, and this says what epoll does of them. */
static void many_at_once(void)
{
	static int pipes[PIPES][2], back[2];
	struct event events[PIPES + 1];
	long group = must(call(EPOLL_CREATE, 0, 0, 0, 0, 0, 0), "epoll"), child, came;
	int wait, one, heard;
	char byte;

	must(call(PIPE, (long)back, 0, 0, 0, 0, 0), "a pipe");
	for (one = 0; one < PIPES; one++) {
		struct event event = { .events = 1, .data = 0x1234567800000000UL + (word)one };

		must(call(PIPE, (long)pipes[one], 0, 0, 0, 0, 0), "a pipe");
		must(call(EPOLL_CTL, group, 1, pipes[one][0], (long)&event, 0, 0), "a pipe for epoll");
	}
	child = must(call(MAKE, 17, 0, 0, 0, 0, 0), "no other program");
	if (!child) {
		for (wait = 0; wait < WAITS; wait++) {
			for (one = 0; one < PIPES; one++)
				must(call(WRITE, pipes[(one + wait) % PIPES][1], (long)&wait, 1, 0, 0, 0), "a write");
			must(call(READ, back[0], (long)&byte, 1, 0, 0, 0), "a read");
		}
		call(EXIT_ALL, 0, 0, 0, 0, 0, 0);
	}
	for (wait = 0; wait < WAITS; wait++) {
		for (heard = 0; heard < PIPES; heard += (int)came) {
			memset(events, 0xa5, sizeof(events));
			came = must(call(EPOLL_PWAIT, group, (long)events, PIPES + 1, -1, 0, 8), "a wait");
			if (!came || came > PIPES)
				fail("epoll says a wrong number", came);
			for (one = 0; one <= PIPES; one++) {
				word data = events[one].data, which = data - 0x1234567800000000UL;

				if (one >= came) {
					if (events[one].events != 0xa5a5a5a5U)
						fail("epoll wrote more than it says", one);
					continue;
				}
				if (events[one].events != 1 || which >= PIPES)
					fail("epoll says it of another", (long)data);
				must(call(READ, pipes[which][0], (long)&byte, 1, 0, 0, 0), "a read");
				if (byte != (char)wait)
					fail("another byte came", byte);
			}
		}
		must(call(WRITE, back[1], (long)&byte, 1, 0, 0, 0), "a write");
	}
	must(call(WAIT, child, 0, 0, 0, 0, 0), "the other program's end");
	say("binder: epoll says what came, and nothing else\n");
}

void begin(long *stack)
{
	int first = call(GETPID, 0, 0, 0, 0, 0, 0) == 1, ready[2];
	const char *folder = first ? "/host" : stack[0] > 1 ? (const char *)stack[2] : 0;
	long answerer;
	char byte;

	if (!folder)
		fail("say an empty folder", 0);
	makes(folder);
	must(call(PIPE, (long)ready, 0, 0, 0, 0, 0), "a pipe");
	answerer = must(call(MAKE, 17, 0, 0, 0, 0, 0), "no other program");
	if (!answerer)
		answers(folder, ready[1]);
	/* Without its own end the pipe ends with the other program. */
	must(call(READ, ready[0], (long)&byte, 1, 0, 0, 0), "nobody to ask");
	opens(folder);
	rounds("binder: a request with 64 bytes and its answer take ", LITTLE);
	rounds("binder: a request with 8 KiB and its answer take ", MUCH);
	without_answers();
	many_at_once();
	call(KILL, answerer, 9, 0, 0, 0, 0);
	must(call(WAIT, answerer, 0, 0, 0, 0, 0), "the other program's end");
	/* Once more, for the numbers with both on one processor: each wake has the other one's sleep before it. */
	must(call(PIPE, (long)ready, 0, 0, 0, 0, 0), "a pipe");
	runs_on(1);
	answerer = must(call(MAKE, 17, 0, 0, 0, 0, 0), "no other program");
	if (!answerer)
		answers(folder, ready[1]);
	must(call(READ, ready[0], (long)&byte, 1, 0, 0, 0), "nobody to ask");
	rounds("binder: a request with 64 bytes and its answer on one processor take ", LITTLE);
	call(KILL, answerer, 9, 0, 0, 0, 0);
	must(call(WAIT, answerer, 0, 0, 0, 0, 0), "the other program's end");
	say("binder: all that was sent came as it was\n");
	/* The folder is empty again once nobody has a file there open. */
	call(UMOUNT, (long)folder, 2, 0, 0, 0, 0);
	if (first)
		call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
	for (;;)
		call(EXIT_ALL, 0, 0, 0, 0, 0, 0);
}

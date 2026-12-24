// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the kernel's answers cost a program, timed one by one with the processor's own counter: a
 * system call, a byte read and written, a wake of another thread, a page's first touch, a process
 * made and ended, and a program run in it, in a small process and in one as large as an app's.
 *
 * It uses no library, so the same file runs as a check of the kernel's first program and in a
 * guest that is up, as an ordinary user:
 *
 *   clang --target=x86_64-linux-gnu -O2 -ffreestanding -fno-stack-protector -nostdlib -static \
 *     -fuse-ld=lld -o cost cost.c
 *   cost          the whole table, in well under a minute
 *   cost check    a tenth of the rounds, and status 7 when nothing took far too long
 *
 * It also checks that limits on the time on a processor hold for a program that makes no calls.
 *
 * On x86-64 the first two lines tell where a call's time goes. `cpuid` leaves the compartment and is
 * answered in the program's own host process, so it costs the way out and back alone. A system
 * call has that too, and the way to the kernel's process and back on top. `cpuid` also says on
 * what kind of processor the program's host thread runs, and the length of a loop how fast that
 * is. Where the host runs the program's code itself, `cpuid` leaves nothing and costs next to none.
 */

typedef unsigned long word;
typedef unsigned int half;

#define PAGE 4096UL
#define ROUNDS 5000
#define LARGE_PAGES 2048
#define LARGE_MAPS 1000
#define ANSWER 7

#define READ_WRITE 3
#define READ_ONLY 1
#define MAP_OWN 0x22		/* MAP_PRIVATE | MAP_ANONYMOUS */
#define SIGKILL 9
#define SIGUSR1 10
#define SIGCHLD 17
#define SIGXCPU 24
#define SIGPROF 27
#define ITIMER_REAL 0
#define ITIMER_PROF 2
#define RLIMIT_CPU 0
#define SECOND 1000000000UL
#define FUTEX_WAIT_OWN 128
#define FUTEX_WAKE_OWN 129
#define AT_CWD (-100)
#define ENOENT 2
#define DEVICE 0x2180		/* S_IFCHR, for its owner to read and write */

#if defined(__x86_64__)

enum { READ = 0, WRITE = 1, MMAP = 9, MPROTECT = 10, MUNMAP = 11, GETPPID = 110, CLONE = 56,
       EXECVE = 59, EXIT = 60, WAIT4 = 61, FUTEX = 202, SETAFFINITY = 203, GETAFFINITY = 204,
       CLOCK = 228, EXIT_ALL = 231, OPENAT = 257, GETPID = 39, KILL = 62, SIGACTION = 13,
       PIPE = 293, GETRUSAGE = 98, MKNODAT = 259, UNLINKAT = 263, MKDIRAT = 258,
       PRLIMIT = 302, SETITIMER = 38, NANOSLEEP = 35, MOUNT = 165, UMOUNT = 166, CLOSE = 3 };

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

static inline word counter(void)
{
	half low, high;

	__asm__ volatile("lfence\n\trdtsc\n\tlfence" : "=a" (low), "=d" (high) : : "memory");
	return (word)high << 32 | low;
}

#define HAS_CPUID 1
static half cpuid(half leaf)
{
	half a = leaf, b, c = 0, d;

	__asm__ volatile("cpuid" : "+a" (a), "=b" (b), "+c" (c), "=d" (d));
	return a;
}

/* `rounds` steps that wait for one another, one cycle each. */
static void steps(word rounds)
{
	__asm__ volatile("1:	dec %0\n\tjnz 1b" : "+r" (rounds) : : "cc");
}

/* Starts `other` on the stack that ends at `top`, as a thread. */
long start_thread(word top);
__asm__(
"	.text\n"
"	.globl _start\n"
"_start:	xorl %ebp, %ebp\n"
"	movq %rsp, %rdi\n"
"	andq $-16, %rsp\n"
"	call begin\n"
"	ud2\n"
"	.globl start_thread\n"
"start_thread:	movq %rdi, %rsi\n"
"	movl $0x50f00, %edi\n"
"	xorl %edx, %edx\n"
"	xorl %r10d, %r10d\n"
"	xorl %r8d, %r8d\n"
"	movl $56, %eax\n"
"	syscall\n"
"	testq %rax, %rax\n"
"	jnz 1f\n"
"	xorl %ebp, %ebp\n"
"	call other\n"
"	ud2\n"
"1:	ret\n"
"	.globl handled\n"
"handled:	movl $15, %eax\n"
"	syscall\n"
"	ud2\n");

#elif defined(__aarch64__)

enum { READ = 63, WRITE = 64, MMAP = 222, MPROTECT = 226, MUNMAP = 215, GETPPID = 173, CLONE = 220,
       EXECVE = 221, EXIT = 93, WAIT4 = 260, FUTEX = 98, SETAFFINITY = 122, GETAFFINITY = 123,
       CLOCK = 113, EXIT_ALL = 94, OPENAT = 56, GETPID = 172, KILL = 129, SIGACTION = 134,
       PIPE = 59, GETRUSAGE = 165, MKNODAT = 33, UNLINKAT = 35, MKDIRAT = 34,
       PRLIMIT = 261, SETITIMER = 103, NANOSLEEP = 101, MOUNT = 40, UMOUNT = 39, CLOSE = 57 };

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

static inline word counter(void)
{
	word now;

	__asm__ volatile("isb\n\tmrs %0, cntvct_el0\n\tisb" : "=r" (now) : : "memory");
	return now;
}

#define HAS_CPUID 0
static half cpuid(half leaf)
{
	return leaf - leaf;
}

static void steps(word rounds)
{
	__asm__ volatile("1:	subs %0, %0, #1\n\tb.ne 1b" : "+r" (rounds) : : "cc");
}

long start_thread(word top);
__asm__(
"	.text\n"
"	.globl _start\n"
"_start:	mov x29, #0\n"
"	mov x0, sp\n"
"	bl begin\n"
"	brk #1\n"
"	.globl start_thread\n"
"start_thread:	mov x1, x0\n"
"	mov x0, #0x0f00\n"
"	movk x0, #0x5, lsl #16\n"
"	mov x2, #0\n"
"	mov x3, #0\n"
"	mov x4, #0\n"
"	mov x8, #220\n"
"	svc #0\n"
"	cbnz x0, 1f\n"
"	mov x29, #0\n"
"	bl other\n"
"	brk #1\n"
"1:	ret\n"
"	.globl handled\n"
"handled:	mov x8, #139\n"
"	svc #0\n"
"	brk #1\n");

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

static word took[ROUNDS];
static char stack[16384] __attribute__((aligned(16)));
static char line[256];
static word filled;

/* Counts in 2^20 ns: a slow counter has few in one. */
static word rate;

static void put(const char *text)
{
	while (*text && filled < sizeof(line))
		line[filled++] = *text++;
}

static void put_number(word number, word width)
{
	char digits[20];
	word count = 0;

	do {
		digits[count++] = (char)('0' + number % 10);
		number /= 10;
	} while (number);
	for (; width > count; width--)
		put(" ");
	while (count && filled < sizeof(line))
		line[filled++] = digits[--count];
}

static void say(void)
{
	put("\n");
	call(WRITE, 1, (long)line, (long)filled, 0, 0, 0);
	filled = 0;
}

static void leave(long status)
{
	for (;;)
		call(EXIT_ALL, status, 0, 0, 0, 0, 0);
}

static word clock_now(void)
{
	word at[2];

	call(CLOCK, 1, (long)at, 0, 0, 0, 0);
	return at[0] * 1000000000 + at[1];
}

/* What the kernel was asked for has to be there: a measurement of a call that failed says nothing. */
static long must(long result, const char *what)
{
	if (result >= 0 || result < -4095)
		return result;
	put("cost: failed, error ");
	put_number((word)-result, 0);
	put(": ");
	put(what);
	say();
	leave(1);
	return result;
}

static word nanoseconds(word counts)
{
	return (counts << 20) / rate;
}

static void sort(word *of, word count)
{
	word gap, at, to;

	for (gap = count / 2; gap; gap /= 2)
		for (at = gap; at < count; at++) {
			word one = of[at];

			for (to = at; to >= gap && of[to - gap] > one; to -= gap)
				of[to] = of[to - gap];
			of[to] = one;
		}
}

/* Whether something took so long that it is no longer a question of a slow or busy computer. */
static int far_too_long;

/*
 * One line of the table for the first `count` of `took`. `far` is the median, in microseconds, past
 * which the check fails. Returns the median in nanoseconds.
 */
static word tell(const char *what, word count, word far)
{
	word sum = 0, over = 0, at, median;

	for (at = 0; at < count; at++) {
		sum += took[at];
		over += nanoseconds(took[at]) > 20000;
	}
	sort(took, count);
	median = nanoseconds(took[count / 2]);
	put("cost: ");
	put(what);
	for (at = filled; at < 50; at++)
		put(" ");
	put_number(nanoseconds(took[count / 10]), 10);
	put_number(median, 11);
	put_number(nanoseconds(took[count * 9 / 10]), 11);
	put_number(nanoseconds(sum / count), 11);
	/* A side that waits longer than this sleeps and has to be woken (Channel::SPIN). */
	put_number(over * 100 / count, 6);
	put("%");
	if (median / 1000 > far) {
		put("  far too long");
		far_too_long = 1;
	}
	say();
	return median;
}

static char *map(word pages, long access)
{
	return (char *)must(call(MMAP, 0, (long)(pages * PAGE), access, MAP_OWN, -1, 0), "mmap");
}

/* Where a signal's handler returns to, which ends the handling of it (rt_sigreturn). */
void handled(void);

static volatile word signals;

static void on_signal(int signal)
{
	(void)signal;
	signals++;
}

/*
 * A signal the program sends itself: the call, the handler's frame with the thread's whole state in
 * it, and the way back from it, which gives the thread that state again.
 */
static void time_signals(word rounds)
{
	/* SA_RESTORER: the handler returns to `handled`. No signal is held back meanwhile. */
	struct { void (*handler)(int); word flags; void (*restorer)(void); word held; } action = {
		on_signal, 0x04000000, handled, 0,
	};
	long self = call(GETPID, 0, 0, 0, 0, 0, 0);
	word at, from;

	must(call(SIGACTION, SIGUSR1, (long)&action, 0, sizeof(action.held), 0, 0), "rt_sigaction");
	for (at = 0; at < rounds; at++) {
		from = counter();
		must(call(KILL, self, SIGUSR1, 0, 0, 0, 0), "kill");
		took[at] = counter() - from;
	}
	if (signals != rounds)
		must(-1, "a signal was not handled");
	tell("a signal of its own, handled", rounds, 2000);
}

/*
 * Opens the kernel's own device `path`, whose number is `number`. The kernel's first program has no
 * node for it, so one is made for as long as it takes to open it.
 */
static long device(const char *path, long access, long number)
{
	long file = call(OPENAT, AT_CWD, (long)path, access, 0, 0, 0);

	if (file != -ENOENT)
		return must(file, path);
	must(call(MKNODAT, AT_CWD, (long)path, DEVICE, number, 0, 0), path);
	file = must(call(OPENAT, AT_CWD, (long)path, access, 0, 0, 0), path);
	must(call(UNLINKAT, AT_CWD, (long)path, 0, 0, 0, 0), path);
	return file;
}

static void time_calls(word rounds)
{
	long zero = device("/dev/zero", 0, 0x105);
	long null = device("/dev/null", 1, 0x103);
	word at, from;
	char byte = 0;

	if (HAS_CPUID) {
		for (at = 0; at < rounds; at++) {
			from = counter();
			cpuid(0);
			took[at] = counter() - from;
		}
		tell("out of the compartment and back (cpuid)", rounds, 1000);
	}
	for (at = 0; at < rounds; at++) {
		from = counter();
		call(GETPPID, 0, 0, 0, 0, 0, 0);
		took[at] = counter() - from;
	}
	tell("a system call (getppid)", rounds, 2000);
	for (at = 0; at < rounds; at++) {
		from = counter();
		call(READ, zero, (long)&byte, 1, 0, 0, 0);
		took[at] = counter() - from;
	}
	tell("a byte read (/dev/zero)", rounds, 2000);
	for (at = 0; at < rounds; at++) {
		from = counter();
		call(WRITE, null, (long)&byte, 1, 0, 0, 0);
		took[at] = counter() - from;
	}
	tell("a byte written (/dev/null)", rounds, 2000);
}

/* Whose turn it is: 0 the first thread's, 1 the other's, 2 the other's to end, 3 to only compute. */
static half turn;

static void pass_turn(half to)
{
	__atomic_store_n(&turn, to, __ATOMIC_SEQ_CST);
	call(FUTEX, (long)&turn, FUTEX_WAKE_OWN, 1, 0, 0, 0);
}

static void await_turn(half mine)
{
	half now;

	/* `mine` is 0 or 1. 2 is the other thread's as well. */
	while ((now = __atomic_load_n(&turn, __ATOMIC_SEQ_CST)) == 1 - mine)
		call(FUTEX, (long)&turn, FUTEX_WAIT_OWN, now, 0, 0, 0);
}

void other(void);
void other(void)
{
	while (turn == 3)
		steps(1000);
	for (;;) {
		await_turn(1);
		if (__atomic_load_n(&turn, __ATOMIC_SEQ_CST) == 2)
			break;
		pass_turn(0);
	}
	for (;;)
		call(EXIT, 0, 0, 0, 0, 0, 0);
}

static void time_wakes(word rounds)
{
	word at, from;

	must(start_thread((word)(stack + sizeof(stack))), "a thread");
	for (at = 0; at < rounds; at++) {
		from = counter();
		pass_turn(1);
		await_turn(0);
		took[at] = counter() - from;
	}
	pass_turn(2);
	tell("another thread woken, and its wake back", rounds, 10000);
}

static void time_pages(word rounds)
{
	char *pages = map(rounds, READ_WRITE);
	word at, from;

	for (at = 0; at < rounds; at++) {
		from = counter();
		*(volatile char *)(pages + at * PAGE) = 1;
		took[at] = counter() - from;
	}
	tell("a page's first touch", rounds, 10000);
	must(call(MUNMAP, (long)pages, (long)(rounds * PAGE), 0, 0, 0, 0), "munmap");
	rounds /= 4;
	for (at = 0; at < rounds; at++) {
		from = counter();
		pages = map(1, READ_WRITE);
		*(volatile char *)pages = 1;
		call(MUNMAP, (long)pages, PAGE, 0, 0, 0, 0);
		took[at] = counter() - from;
	}
	tell("a page mapped, touched and unmapped", rounds, 20000);
}

/*
 * A thousand steps of plain work, which asks the kernel for nothing: integer steps, then reads of
 * one word in each page of so much memory, each of which says where the next one is.
 */
static void time_work(word rounds, word most)
{
	static const struct {
		word pages;
		const char *what;
	} walks[] = {
		{ 512, "1000 reads, one a page, over 2 MiB" },
		{ 8192, "1000 reads, one a page, over 32 MiB" },
		{ 65536, "1000 reads, one a page, over 256 MiB" },
	};
	word at, step, from, walk;

	for (at = 0; at < rounds; at++) {
		from = counter();
		steps(1000);
		took[at] = counter() - from;
	}
	tell("1000 integer steps", rounds, 1000);
	for (walk = 0; walk < sizeof(walks) / sizeof(walks[0]); walk++) {
		word pages = walks[walk].pages;
		char *memory;
		word *next;

		if (pages > most)
			break;
		memory = map(pages, READ_WRITE);
		/* An odd number of pages on is no stride a processor foresees, and meets every page. */
		for (at = 0; at < pages; at++) {
			word to = (at + 2531) % pages;

			*(word *)(memory + at * PAGE + at % 61 * 64) =
				(word)(memory + to * PAGE + to % 61 * 64);
		}
		next = (word *)memory;
		for (at = 0; at < rounds; at++) {
			from = counter();
			for (step = 0; step < 1000; step++)
				next = (word *)*(volatile word *)next;
			took[at] = counter() - from;
		}
		tell(walks[walk].what, rounds, 10000);
		must(call(MUNMAP, (long)memory, (long)(pages * PAGE), 0, 0, 0, 0), "munmap");
	}
}

/* A process that ends at once, or one that runs this program for it, `rounds` times. */
static void time_processes(char *own, char **environment, word rounds, const char *made,
			   const char *all, const char *run)
{
	static word forks[64];
	char *arguments[] = { own, "=", 0 };
	word programs, at, from;

	for (programs = 0; programs < 2; programs++) {
		for (at = 0; at < rounds; at++) {
			half status = 0;
			long child;

			from = counter();
			child = must(call(CLONE, SIGCHLD, 0, 0, 0, 0, 0), "fork");
			if (!child) {
				if (programs)
					call(EXECVE, (long)own, (long)arguments, (long)environment,
					     0, 0, 0);
				leave(programs ? 1 : ANSWER);
			}
			forks[at] = counter() - from;
			must(call(WAIT4, child, (long)&status, 0, 0, 0, 0), "wait4");
			took[at] = counter() - from;
			if (status != ANSWER << 8)
				must(-1, "a process did not end as it should");
		}
		tell(programs ? run : all, rounds, 5000000);
		if (programs)
			break;
		for (at = 0; at < rounds; at++)
			took[at] = forks[at];
		tell(made, rounds, 5000000);
	}
}

/*
 * A process made by fork has what its maker had when it was made, whatever the maker writes next,
 * and the maker goes on with its own. The pages are in many maps that lie together, some of which
 * nobody may write, so the maker's are taken from it as a range that its maps are only parts of.
 */
#define SHARED 64
static void check_shared(void)
{
	char *pages = map(SHARED + 1, READ_WRITE);
	half ends[2], status = 0;
	word at;
	long child;
	char byte = 0;

	for (at = 0; at < SHARED; at++)
		*(volatile word *)(pages + at * PAGE) = at + 1;
	for (at = 3; at < SHARED; at += 8)
		must(call(MPROTECT, (long)(pages + at * PAGE), PAGE, READ_ONLY, 0, 0, 0), "mprotect");
	must(call(PIPE, (long)ends, 0, 0, 0, 0, 0), "pipe2");
	child = must(call(CLONE, SIGCHLD, 0, 0, 0, 0, 0), "fork");
	if (!child) {
		must(call(READ, ends[0], (long)&byte, 1, 0, 0, 0), "a byte of the maker's");
		for (at = 0; at < SHARED; at++)
			if (*(volatile word *)(pages + at * PAGE) != at + 1)
				leave(1);
		leave(ANSWER);
	}
	for (at = 0; at < SHARED; at++)
		if (at % 8 != 3)
			*(volatile word *)(pages + at * PAGE) = at + 1000;
	/* One it had not touched before either. */
	*(volatile word *)(pages + SHARED * PAGE) = 1;
	must(call(WRITE, ends[1], (long)&byte, 1, 0, 0, 0), "a byte for the child");
	must(call(WAIT4, child, (long)&status, 0, 0, 0, 0), "wait4");
	if (status != ANSWER << 8)
		must(-1, "a process made by fork saw what its maker wrote after");
	for (at = 0; at < SHARED; at++)
		if (*(volatile word *)(pages + at * PAGE) != (at % 8 != 3 ? at + 1000 : at + 1))
			must(-1, "a process that forked lost what it wrote after");
	must(call(MUNMAP, (long)pages, (SHARED + 1) * PAGE, 0, 0, 0, 0), "munmap");
}

/* How many pages the program asked the kernel for so far, by touching them. */
static word faults(void)
{
	static word usage[18];

	must(call(GETRUSAGE, 0, (long)usage, 0, 0, 0, 0), "getrusage");
	/* Those that waited for a disk, and those that did not. */
	return usage[8] + usage[9];
}

/*
 * A page that a process touches for the first time brings those around it that the kernel has for
 * the process already, and that it has not used: here the ones a child has from its maker. So it
 * reads them without asking for any. They are in the 64 KiB that the page is in.
 */
#define AROUND 16
static void check_neighbours(void)
{
	word pages = (word)map(3 * AROUND, READ_WRITE);
	half status = 0;
	word at, turn_of;
	long child;

	pages = (pages + AROUND * PAGE - 1) & ~(AROUND * PAGE - 1);
	/* Two such places, and in each a page that its maker never touched, not at an end. */
	for (at = 0; at < 2 * AROUND; at++)
		if (at % AROUND != 5)
			*(volatile word *)(pages + at * PAGE) = at + 1;
	child = must(call(CLONE, SIGCHLD, 0, 0, 0, 0, 0), "fork");
	if (!child) {
		word asked = 0, wrong = 0;

		/* The first place has the child's own code and stack there. The second is judged. */
		for (turn_of = 0; turn_of < 2; turn_of++) {
			word place = pages + turn_of * AROUND * PAGE;

			asked = faults();
			*(volatile word *)(place + 5 * PAGE) = 1;
			for (at = 0; at < AROUND; at++)
				if (at != 5)
					wrong += *(volatile word *)(place + at * PAGE) !=
						 turn_of * AROUND + at + 1;
			asked = faults() - asked;
		}
		/* The status says how many it asked for. */
		leave(wrong ? 99 : asked);
	}
	must(call(WAIT4, child, (long)&status, 0, 0, 0, 0), "wait4");
	if (status != 1 << 8) {
		put("cost: a page touched among 15 that the kernel had: status ");
		put_number(status, 0);
		put(", 256 for one fault");
		say();
		must(-1, "a page did not bring the ones around it");
	}
}

/* The process's own time on a processor. */
static word own_time(void)
{
	word at[2];

	call(CLOCK, 2, (long)at, 0, 0, 0, 0);
	return at[0] * SECOND + at[1];
}

static void handle(int signal)
{
	struct { void (*handler)(int); word flags; void (*restorer)(void); word held; } action = {
		on_signal, 0x04000000, handled, 0,
	};

	signals = 0;
	must(call(SIGACTION, signal, (long)&action, 0, sizeof(action.held), 0, 0), "rt_sigaction");
}

/* `which` rings once `first` is over, and each `next` after, in microseconds. */
static void timer(long which, word first, word next)
{
	word setting[4] = { next / 1000000, next % 1000000, first / 1000000, first % 1000000 };

	must(call(SETITIMER, which, (long)setting, 0, 0, 0, 0), "setitimer");
}

static void rest(word milliseconds)
{
	word time[2] = { milliseconds / 1000, milliseconds % 1000 * 1000000 };

	call(NANOSLEEP, (long)time, 0, 0, 0, 0, 0);
}

static half ends[2];

/* The soft limit's signal finds a loop that asks the kernel for nothing, and the hard one ends it. */
static void loops_past_its_limit(void)
{
	word limits[2] = { 1, 2 }, ran;

	handle(SIGXCPU);
	must(call(PRLIMIT, 0, RLIMIT_CPU, (long)limits, 0, 0, 0), "prlimit");
	while (!signals)
		steps(1000);
	ran = own_time();
	if (ran < SECOND * 9 / 10 || ran > SECOND * 3 / 2)
		leave(2);
	must(call(WRITE, ends[1], (long)&ran, 1, 0, 0, 0), "a byte for the maker");
	for (;;)
		steps(1000);
}

static void loops_under_a_timer(void)
{
	word from, ran;

	handle(SIGPROF);
	from = own_time();
	timer(ITIMER_PROF, 20000, 20000);
	while (signals < 3)
		steps(1000);
	ran = own_time() - from;
	leave(ran < SECOND / 25 || ran > SECOND ? 2 : ANSWER);
}

/*
 * The time of a timer begins as it is set, whatever another thread, which asks the kernel for
 * nothing, ran before. That one runs as long as the clock does, so the timer takes as long too.
 */
static void waits_beside_a_loop(void)
{
	word from, took_all;

	turn = 3;
	must(start_thread((word)(stack + sizeof(stack))), "a thread");
	rest(300);
	handle(SIGPROF);
	from = clock_now();
	timer(ITIMER_PROF, 200000, 0);
	while (!signals)
		rest(10);
	took_all = clock_now() - from;
	leave(took_all < SECOND / 8 ? 2 : ANSWER);
}

static void loops_without_a_limit(void)
{
	while (own_time() < SECOND / 10)
		steps(100000);
	leave(ANSWER);
}

/* How a child that does what `does` does ended. One that hears of no limit ends after a while. */
static half child_that(void (*does)(void))
{
	half status = 0;
	long child = must(call(CLONE, SIGCHLD, 0, 0, 0, 0, 0), "fork");

	if (!child) {
		timer(ITIMER_REAL, 30000000, 0);
		does();
		leave(1);
	}
	must(call(WAIT4, child, (long)&status, 0, 0, 0, 0), "wait4");
	return status;
}

static void ends_with(half status, half wanted, const char *what)
{
	if (status == wanted)
		return;
	put("cost: ");
	put(what);
	put(": status ");
	put_number(status, 0);
	put(" where it should be ");
	put_number(wanted, 0);
	say();
	leave(1);
}

/* How often the kernel asked the host to ring for a limit (kernel/limits.c). */
static word rings_asked(void)
{
	char text[32];
	word number = 0;
	long file, length, at;

	file = must(call(OPENAT, AT_CWD, (long)"/sys/module/limits/parameters/armed", 0, 0, 0, 0),
		    "how often the host was asked to ring");
	length = must(call(READ, file, (long)text, sizeof(text), 0, 0, 0), "read");
	for (at = 0; at < length && text[at] >= '0' && text[at] <= '9'; at++)
		number = number * 10 + (word)(text[at] - '0');
	call(CLOSE, file, 0, 0, 0, 0, 0);
	return number;
}

/*
 * Limits on the time on a processor hold for a program that makes no calls, which a host may run
 * by itself. Where only the kernel's first program runs beside this, a process without a limit is
 * seen to ask nothing of the host; among an Android's processes others may have limits.
 */
static void check_limits(int alone)
{
	char byte;

	must(call(PIPE, (long)ends, 0, 0, 0, 0, 0), "pipe2");
	ends_with(child_that(loops_past_its_limit), SIGKILL, "a loop past its limit of time");
	/* It wrote as the soft limit's signal came. Nobody else can, so this does not wait. */
	call(CLOSE, ends[1], 0, 0, 0, 0, 0);
	if (call(READ, ends[0], (long)&byte, 1, 0, 0, 0) != 1)
		must(-1, "the soft limit's signal did not come before the hard limit");
	call(CLOSE, ends[0], 0, 0, 0, 0, 0);
	ends_with(child_that(loops_under_a_timer), ANSWER << 8, "a loop under a timer of its time");
	ends_with(child_that(waits_beside_a_loop), ANSWER << 8, "a timer of time beside a loop");
	if (alone) {
		word before;

		call(MKDIRAT, AT_CWD, (long)"/sys", 0700, 0, 0, 0);
		must(call(MOUNT, (long)"sysfs", (long)"/sys", (long)"sysfs", 0, 0, 0), "sysfs");
		before = rings_asked();
		ends_with(child_that(loops_without_a_limit), ANSWER << 8, "a loop without a limit");
		if (rings_asked() != before)
			must(-1, "the host was asked to ring for a process without a limit");
		must(call(UMOUNT, (long)"/sys", 0, 0, 0, 0, 0), "umount");
	}
}

/* An app's process has some thousands of pages of its own in a thousand maps or more. */
static void grow(void)
{
	char *pages = map(LARGE_PAGES, READ_WRITE);
	word at;

	for (at = 0; at < LARGE_PAGES; at++)
		*(volatile char *)(pages + at * PAGE) = 1;
	/* Every other page has another access, so that no two are one map. */
	for (at = 0; at < LARGE_MAPS; at += 2)
		must(call(MPROTECT, (long)(pages + at * PAGE), PAGE, READ_ONLY, 0, 0, 0), "mprotect");
}

/* How fast the processor is that the program's thread is on, in steps in a microsecond. */
static word speed(void)
{
	word from = counter();

	steps(200000);
	return 200000 * 1000 / (nanoseconds(counter() - from) + 1);
}

/* The kind of the host's processor the thread is on: 0x40 is Core, 0x20 is Atom, 0 is unknown. */
static half kind(void)
{
	return HAS_CPUID && cpuid(0) >= 0x1a ? cpuid(0x1a) >> 24 : 0;
}

/* A line for each processor of the guest's that the program may use. */
static void time_processors(word rounds)
{
	static word all[128], one[128];
	word at, number, from, count = 0;
	long length = must(call(GETAFFINITY, 0, sizeof(all), (long)all, 0, 0, 0), "getaffinity");

	put("cost: pinned to the guest's processor: a call's median (ns), its 90th of 100, cpuid's");
	say();
	put("cost: median, steps in a microsecond, and the calls made on the host's fast cores");
	say();
	for (number = 0; number < (word)length * 8 && count < 64; number++) {
		word fast = 0, looked = 0, median;

		if (!(all[number / 64] >> number % 64 & 1))
			continue;
		count++;
		one[number / 64] = 1UL << number % 64;
		must(call(SETAFFINITY, 0, sizeof(one), (long)one, 0, 0, 0), "setaffinity");
		one[number / 64] = 0;
		for (at = 0; at < rounds; at++) {
			from = counter();
			call(GETPPID, 0, 0, 0, 0, 0, 0);
			took[at] = counter() - from;
			if (at % 32 == 0) {
				looked++;
				fast += kind() == 0x40;
			}
		}
		sort(took, rounds);
		median = nanoseconds(took[rounds / 2]);
		put("cost: ");
		put_number(number, 4);
		put_number(median, 9);
		put_number(nanoseconds(took[rounds * 9 / 10]), 9);
		for (at = 0; at < rounds / 4; at++) {
			from = counter();
			cpuid(0);
			took[at] = counter() - from;
		}
		sort(took, rounds / 4);
		put_number(nanoseconds(took[rounds / 8]), 9);
		put_number(speed(), 7);
		put_number(fast * 100 / looked, 6);
		put("%");
		say();
	}
	must(call(SETAFFINITY, 0, length, (long)all, 0, 0, 0), "setaffinity");
}

static int same(const char *one, const char *two)
{
	while (*one && *one == *two)
		one++, two++;
	return *one == *two;
}

void begin(word *start);
void begin(word *start)
{
	word count = start[0], part = 1, from, at;
	char **arguments = (char **)(start + 1);
	char **environment = arguments + count + 1;

	/* The program that a process of time_processes() runs. */
	if (count > 1 && same(arguments[1], "="))
		leave(ANSWER);
	if (count > 1 && same(arguments[1], "check"))
		part = 10;
	/* The pages of the results are there before the first is written. */
	for (at = 0; at < ROUNDS; at++)
		took[at] = 1;
	from = clock_now();
	at = counter();
	while (clock_now() - from < 20000000)
		steps(1000);
	rate = ((counter() - at) << 20) / (clock_now() - from);
	if (!rate)
		rate = 1;

	put("cost: nanoseconds                                 ");
	put("  10th/100     median   90th/100       mean  >20us");
	say();
	time_work(ROUNDS / part, part == 1 ? 65536 : 512);
	time_calls(ROUNDS / part);
	time_signals(ROUNDS / part);
	time_wakes(ROUNDS / 2 / part);
	time_pages(2000 / part);
	check_shared();
	check_neighbours();
	/* The kernel's first program made this one, or a shell did. */
	check_limits(call(GETPPID, 0, 0, 0, 0, 0, 0) == 1);
	time_processes(arguments[0], environment, part == 1 ? 20 : 4, "a process made, until its maker goes on",
		       "a process made, ended and waited for", "the same with a program run in it");
	grow();
	time_processes(arguments[0], environment, part == 1 ? 10 : 3, "as large as an app: made",
		       "as large as an app: ended and waited for",
		       "as large as an app: with a program run");
	time_processors(1000 / part);
	leave(far_too_long ? 2 : ANSWER);
}

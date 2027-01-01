// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * hosted_data with `plain` (arch/hosted/fs/plain.c): what files hold is in files of the host as it is.
 *
 * It is the first program of a kernel of its own (rdinit=/plain). It mounts the ext4 of the guest's data and
 * hosted_data over a folder of it, and does with files what programs do with those of an ext4: it writes and
 * reads them, has them in its memory, makes them longer and shorter, leaves holes in them and asks for
 * room, finds them by their handles and lays an overlayfs over them. What write() put into a file is in
 * the memory of whoever maps it at once, and the other way round. A file that is read in order in memory
 * comes in larger parts, and no other does. The pages that a linker writes addresses into are there before it does
 * (arch/hosted/mm/links.c), and it says how long that takes with a table that the kernel knows and without.
 *
 * Then it makes more files than the small ext4 has places for: that has to grow. In the end it unmounts it all,
 * mounts it again and finds everything as it was, and once more with a limit to what the files take. plain.sh
 * looks at the host's files after that.
 *
 * It uses no library (cost.c says how it is built). It powers off when all is as it should be, and ends
 * with status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;
typedef unsigned int half;

#define PAGE 4096L
#define PIECE 65536L
#define MIB (1L << 20)
#define AT_CWD (-100)
#define READ_WRITE 2
#define MADE 0100
#define EMPTIED 01000
#define ENOENT 2
#define ENODATA 61
#define ENXIO 6
#define ENOSPC 28
#define EOPNOTSUPP 95
#define DISK 0060600
#define DATA_DISK 0x10302	/* 259:2 */
#define KEEP_SIZE 1
#define PUNCH_HOLE 3		/* and FALLOC_FL_KEEP_SIZE */
#define ZERO_RANGE 16
#define COLLAPSE 8
#define SEEK_DATA 3
#define SEEK_HOLE 4
#define SHARED 1
#define PRIVATE 2
#define FILES 20000
/* MS_RDONLY, MS_REMOUNT and MNT_DETACH */
#define READ_ONLY 1
#define REMOUNTED 32
#define DETACHED 2
/* FS_IOC_ENABLE_VERITY and what goes with it. */
#define ENABLE_VERITY 0x40806685L
#define MEASURE_VERITY 0xc0046686L
#define READ_VERITY_METADATA 0xc0286687L

#if defined(__x86_64__)

#define PAST_CACHE 040000	/* O_DIRECT */

enum { READ = 0, WRITE = 1, CLOSE = 3, FSTAT = 5, LSEEK = 8, MMAP = 9, MUNMAP = 11, IOCTL = 16, PREAD = 17, PWRITE = 18,
       MINCORE = 27, NANOSLEEP = 35, FSYNC = 74, FTRUNCATE = 77, STATFS = 137, GETDENTS = 217, MOUNT = 165, UMOUNT = 166, REBOOT = 169,
       SETXATTR = 188, GETXATTR = 191, REMOVEXATTR = 197, EXIT_ALL = 231, OPENAT = 257, MKDIRAT = 258, MKNODAT = 259, CLOCK_GETTIME = 228,
       CLONE = 56, EXIT = 60, WAIT = 61,
       UNLINKAT = 263, RING_SETUP = 425, RING_REGISTER = 427, SPLICE = 275, TEE = 276, PIPE2 = 293, UTIMENSAT = 280, FALLOCATE = 285, NAME_TO_HANDLE = 303, OPEN_BY_HANDLE = 304, RENAMEAT = 316, SYNCFS = 306 };

/* struct stat */
struct about {
	word device, number, links;
	half mode, uid, gid, unused;
	word special;
	long size, block_size, blocks, read[2], written[2], changed[2], rest[3];
};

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
"	.globl thread\n"
"thread:	movq %rdx, %r10\n"
"	xorl %edx, %edx\n"
"	xorl %r8d, %r8d\n"
"	movl $56, %eax\n"
"	syscall\n"
"	testq %rax, %rax\n"
"	jnz 1f\n"
"	xorl %ebp, %ebp\n"
"	movq (%rsp), %rdi\n"
"	call thread_runs\n"
"	ud2\n"
"1:	ret\n");

#elif defined(__aarch64__)

#define PAST_CACHE 0200000	/* O_DIRECT */

enum { IOCTL = 29, SETXATTR = 5, GETXATTR = 8, REMOVEXATTR = 14, MKNODAT = 33, MKDIRAT = 34, UNLINKAT = 35, UMOUNT = 39, MOUNT = 40, STATFS = 43,
       NANOSLEEP = 101, CLOCK_GETTIME = 113, CLONE = 220, EXIT = 93, WAIT = 260,
       FTRUNCATE = 46, FALLOCATE = 47, OPENAT = 56, CLOSE = 57, PIPE2 = 59, SPLICE = 76, TEE = 77, GETDENTS = 61, LSEEK = 62, READ = 63, WRITE = 64, PREAD = 67,
       PWRITE = 68, FSTAT = 80, FSYNC = 82, UTIMENSAT = 88, EXIT_ALL = 94, REBOOT = 142, MUNMAP = 215,
       MINCORE = 232, MMAP = 222, NAME_TO_HANDLE = 264, OPEN_BY_HANDLE = 265, RENAMEAT = 276, SYNCFS = 267, RING_SETUP = 425, RING_REGISTER = 427 };

struct about {
	word device, number;
	half mode, links, uid, gid;
	word special, unused;
	long size;
	int block_size, padding;
	long blocks, read[2], written[2], changed[2];
	half rest[2];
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
"	bl begin\n"
"	brk #1\n"
"	.globl thread\n"
"thread:	mov x4, x2\n"
"	mov x2, #0\n"
"	mov x3, #0\n"
"	mov x8, #220\n"
"	svc #0\n"
"	cbnz x0, 1f\n"
"	mov x29, #0\n"
"	ldr x0, [sp]\n"
"	bl thread_runs\n"
"	brk #1\n"
"1:	ret\n");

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

/* -------- what is said -------- */

static void say(const char *text)
{
	word length = 0;

	while (text[length])
		length++;
	call(WRITE, 1, (long)text, (long)length, 0, 0, 0);
}

static void say_number(const char *before, long number)
{
	char digits[24];
	word at = sizeof(digits), left = (word)(number < 0 ? -number : number);

	digits[--at] = 0;
	do
		digits[--at] = (char)('0' + left % 10);
	while (left /= 10);
	if (number < 0)
		digits[--at] = '-';
	say(before);
	say(digits + at);
}

static void gives(long result, long wanted, long line)
{
	if (result == wanted)
		return;
	say_number("plain: failed at line ", line);
	say_number(", which gave ", result);
	say_number(" and not ", wanted);
	say("\n");
	for (;;)
		call(EXIT_ALL, 1, 0, 0, 0, 0, 0);
}

#define GIVES(result, wanted) gives((long)(result), (long)(wanted), __LINE__)
#define CHECK(right) gives((right) ? 1 : 0, 1, __LINE__)

static long must(long result, long line)
{
	if (result < 0 && result >= -4095)
		gives(result, 0, line);
	return result;
}

#define MUST(result) must((long)(result), __LINE__)

/* -------- files -------- */

static long open_file(const char *path, long flags)
{
	return call(OPENAT, AT_CWD, (long)path, flags, 0644, 0, 0);
}

static void close_file(long file)
{
	call(CLOSE, file, 0, 0, 0, 0, 0);
}

static void make_folder(const char *path)
{
	MUST(call(MKDIRAT, AT_CWD, (long)path, 0755, 0, 0, 0));
}

static char bytes[2 * PIECE] __attribute__((aligned(4096)));

static void put(long file, long at, char value, long length)
{
	memset(bytes, value, (word)length);
	GIVES(call(PWRITE, file, (long)bytes, length, at, 0, 0), length);
}

/* Whether the `length` bytes at `at` of the file are all `value`. */
static int holds(long file, long at, char value, long length)
{
	while (length) {
		long one = length < (long)sizeof(bytes) ? length : (long)sizeof(bytes), place;

		if (call(PREAD, file, (long)bytes, one, at, 0, 0) != one)
			return 0;
		for (place = 0; place < one; place++)
			if (bytes[place] != value)
				return 0;
		at += one;
		length -= one;
	}
	return 1;
}

static struct about about(long file)
{
	struct about says;

	MUST(call(FSTAT, file, (long)&says, 0, 0, 0, 0));
	return says;
}

static char *map(long file, long length, long how)
{
	return (char *)MUST(call(MMAP, 0, length, 3, how, file, 0));
}

/* -------- what is checked -------- */

static void mount_with(const char *options)
{
	MUST(call(MOUNT, (long)"/dev/plain-data", (long)"/lower", (long)"ext4", 0, 0, 0));
	call(MKDIRAT, AT_CWD, (long)"/lower/files", 0755, 0, 0, 0);
	MUST(call(MOUNT, (long)"/lower/files", (long)"/data", (long)"hosted_data", 0,
		  (long)options, 0));
}

static void mount_it(void)
{
	mount_with("contents=shared/plain,plain");
}

static void unmount_it(void)
{
	MUST(call(UMOUNT, (long)"/data", 0, 0, 0, 0, 0));
	MUST(call(UMOUNT, (long)"/lower", 0, 0, 0, 0, 0));
}

/* -------- a program that a linker writes addresses into -------- */

/* The first page has the headers and the tags, then come the tables, and then the pages that are written to. */
#define LOADED 640L		/* pages of the part that is written to */
#define TABLE PAGE
#define TABLE_PAGES 16L
#define PART (TABLE + TABLE_PAGES * PAGE)
#define LOADED_LENGTH (PART + LOADED * PAGE)
#define ENTRIES (TABLE_PAGES * PAGE / 24)

struct entry {
	word at, kind, value;
};

/* The table as it is made, and what each page is to have in the end: the numbers of its first words. */
static struct entry table[ENTRIES] __attribute__((aligned(4096)));
static unsigned char written[LOADED];

static long micros(void)
{
	long time[2];

	MUST(call(CLOCK_GETTIME, 1, (long)time, 0, 0, 0, 0));
	return time[0] * 1000000 + time[1] / 1000;
}

/* What byte `at` of the file is where nobody wrote. */
static char filled(long at)
{
	return (char)(at / PAGE * 7 + at % 61 + 1);
}

/*
 * Makes a file such as a linker is given, with a table that writes to `count` of the pages, in no order that the
 * pages have, a few times to each and now and then to one of before. With `packed` the table is one of words with
 * bits (DT_RELR), and in the pages' order, as such are: with 2 it is named as Android's older libraries do. Without
 * `known` its headers are none.
 */
static long make_loaded(const char *path, long count, int packed, int known)
{
	static word words[PAGE / 8] __attribute__((aligned(4096)));
	long file = MUST(open_file(path, READ_WRITE | MADE | EMPTIED)), at, entries = 0, page, state = 5;

	memset(written, 0, sizeof(written));
	memset(table, 0, sizeof(table));
	for (at = 0; at < count; at++) {
		if (packed) {
			page = at * (LOADED / count);
		} else {
			/* Each once: a step that has no part in common with their number. */
			state = (state + 267) % LOADED;
			page = state;
		}
		written[page] = 1;
		if (packed) {
			word *to = (word *)table;

			to[entries++] = (word)(PART + page * PAGE);
			/* The second and the third word behind it. */
			to[entries++] = 6UL << 1 | 1;
			continue;
		}
		for (long turn = 0; turn < 3; turn++)
			table[entries++] = (struct entry){ (word)(PART + page * PAGE + turn * 1000 / 8 * 8), 8,
							   (word)(page + turn) };
		if (at % 5 == 4)
			table[entries++] = (struct entry){ (word)(PART + page * PAGE + 3000), 8, (word)page };
	}
	memset(words, 0, sizeof(words));
	words[0] = known ? 0x00010102464c457fUL : 1;	/* the magic number, 64 bits, little endian, version 1 */
	words[4] = 64;					/* e_phoff */
	words[6] = 56UL << 48 | 64UL << 32;		/* e_phentsize behind e_flags and e_ehsize */
	words[7] = 3;					/* e_phnum */
	/* p_type and p_flags, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_align */
	words[8] = 4UL << 32 | 1;
	words[12] = words[13] = PART;
	words[14] = PAGE;
	words[15] = 6UL << 32 | 1;
	words[16] = words[17] = PART;
	words[19] = words[20] = LOADED * PAGE;
	words[21] = PAGE;
	words[22] = 4UL << 32 | 2;
	words[23] = words[24] = 1024;
	words[26] = words[27] = 3 * 16;
	/* Its tags. */
	words[128] = packed == 2 ? 0x6fffe000 : packed ? 36 : 7;
	words[129] = TABLE;
	words[130] = packed == 2 ? 0x6fffe001 : packed ? 35 : 8;
	words[131] = (word)entries * (packed ? 8 : 24);
	GIVES(call(PWRITE, file, (long)words, PAGE, 0, 0, 0), PAGE);
	GIVES(call(PWRITE, file, (long)table, sizeof(table), TABLE, 0, 0), sizeof(table));
	for (page = PART / PAGE; page < LOADED_LENGTH / PAGE; page++) {
		for (at = 0; at < PAGE; at++)
			((char *)words)[at] = filled(page * PAGE + at);
		GIVES(call(PWRITE, file, (long)words, PAGE, page * PAGE, 0, 0), PAGE);
	}
	return file;
}

/* How many pages of the part at `part` the program has of its own, and `beyond`, those that it did not write to. */
static long copied_pages(long pagemap, const char *part, const unsigned char *wrote, long *beyond)
{
	static word entries[LOADED];
	long page, sum = 0;

	GIVES(call(PREAD, pagemap, (long)entries, sizeof(entries), (long)part / PAGE * 8, 0, 0), sizeof(entries));
	*beyond = 0;
	for (page = 0; page < LOADED; page++) {
		/* There, and no page of a file. */
		if (!(entries[page] >> 63) || entries[page] >> 61 & 1)
			continue;
		sum++;
		*beyond += !wrote[page];
	}
	return sum;
}

/*
 * Does what a linker does with the file: maps it, and goes through the table. How long the writes took. `early` is
 * how many pages were the program's own at the most before it wrote there.
 */
static long loads(long file, long count, int packed, long *early)
{
	static unsigned char wrote[LOADED];
	char *base = (char *)MUST(call(MMAP, 0, LOADED_LENGTH, 1, PRIVATE, file, 0));
	long pagemap = MUST(open_file("/proc/self/pagemap", 0)), at, page, beyond, took, entries = 0;
	volatile const word *tags = (volatile const word *)(base + 1024);
	volatile const word *packs = (volatile const word *)(base + TABLE);
	volatile const struct entry *plain = (volatile const struct entry *)(base + TABLE);
	char *part = base + PART;

	/* MAP_FIXED */
	GIVES(call(MMAP, (long)part, LOADED * PAGE, 3, PRIVATE | 16, file, PART), (long)part);
	entries = (long)tags[3] / (packed ? 8 : 24);
	memset(wrote, 0, sizeof(wrote));
	*early = 0;
	took = -micros();
	for (at = 0; at < entries; at++) {
		if (!packed) {
			*(volatile word *)(base + plain[at].at) = (word)base + plain[at].value;
			wrote[(plain[at].at - PART) / PAGE] = 1;
		} else if (packs[at] & 1) {
			volatile word *to = (volatile word *)(base + packs[at - 1]) + 1;

			to[1] += (word)base;
			to[2] += (word)base;
		} else {
			*(volatile word *)(base + packs[at]) += (word)base;
			wrote[(packs[at] - PART) / PAGE] = 1;
		}
		if (at != entries / 2)
			continue;
		took += micros();
		copied_pages(pagemap, part, wrote, early);
		took -= micros();
	}
	took += micros();
	GIVES(copied_pages(pagemap, part, wrote, &beyond), count);
	/* No page was copied that the table does not have. */
	GIVES(beyond, 0);
	for (at = 0; at < entries && !packed; at++)
		CHECK(*(volatile word *)(base + plain[at].at) == (word)base + plain[at].value);
	/* The rest of each page is the file's. */
	for (page = 0; page < LOADED; page++) {
		word is = 0;

		for (at = 0; at < 8; at++)
			is |= (word)(unsigned char)filled(PART + page * PAGE + at) << at * 8;
		if (packed)
			CHECK(*(volatile word *)(part + page * PAGE) == is + (written[page] ? (word)base : 0));
		for (at = written[page] ? 3500 : 0; at < PAGE; at++)
			CHECK(part[page * PAGE + at] == filled(PART + page * PAGE + at));
	}
	close_file(pagemap);
	MUST(call(MUNMAP, (long)base, LOADED_LENGTH, 0, 0, 0, 0));
	return took;
}

enum { ODD_LENGTH, LONGER_THAN_THE_FILE, ELSEWHERE, NO_BITS, PAST_THE_END, WILD_PLACES, WILD_PARTS, IN_ITSELF, WRONGS };

/*
 * nfr4_a_wrong_table_has_no_page_copied: what a file says of its table is wrong in one way, or the table has no end or
 * leads out of the file. The program writes to 40 pages, finds there what it has to, and has no other copied.
 */
static void is_misled(unsigned int wrong)
{
	static unsigned char wrote[LOADED];
	static word words[TABLE_PAGES * PAGE / 8] __attribute__((aligned(4096)));
	const word full = TABLE_PAGES * PAGE, count = sizeof(words) / sizeof(*words);
	word tags[6] = { 36, TABLE, 35, full, 0, 0 }, at, wild[2] = { 0x7ffffffffffff000UL, ~0UL };
	long file = make_loaded("/data/loaded", 40, 1, 1), page, byte, beyond, pagemap;
	char *base, *part;

	if (wrong == ODD_LENGTH)
		tags[3] = full - 3;
	if (wrong == LONGER_THAN_THE_FILE)
		tags[3] = 1UL << 27;
	if (wrong == ELSEWHERE)
		tags[1] = 0xfffffffffffff000UL;
	if (wrong == IN_ITSELF)
		tags[1] = PART;
	if (wrong == NO_BITS || wrong == PAST_THE_END) {
		for (at = 0; at < count; at++)
			words[at] = wrong == NO_BITS ? 1 : ~0UL;
		/* The page that is written to first, from which each word leads further away. */
		if (wrong == PAST_THE_END)
			words[0] = PART + (LOADED - 1) * PAGE;
		GIVES(call(PWRITE, file, (long)words, sizeof(words), TABLE, 0, 0), sizeof(words));
	}
	if (wrong == WILD_PLACES) {
		tags[0] = 7;
		tags[2] = 8;
		tags[3] = full / 24 * 24;
		memset(table, 0, sizeof(table));
		for (at = 0; at < ENTRIES; at++)
			table[at] = (struct entry){ at ? ~0UL << 40 | at << 12 : PART + (LOADED - 1) * PAGE, 8, 0 };
		GIVES(call(PWRITE, file, (long)table, sizeof(table), TABLE, 0, 0), sizeof(table));
	}
	GIVES(call(PWRITE, file, (long)tags, sizeof(tags), 1024, 0, 0), sizeof(tags));
	/* p_vaddr and p_memsz of the second part: together more than there are addresses. */
	if (wrong == WILD_PARTS) {
		GIVES(call(PWRITE, file, (long)&wild[0], 8, 17 * 8, 0, 0), 8);
		GIVES(call(PWRITE, file, (long)&wild[1], 8, 20 * 8, 0, 0), 8);
	}
	base = (char *)MUST(call(MMAP, 0, LOADED_LENGTH, 1, PRIVATE, file, 0));
	part = base + PART;
	GIVES(call(MMAP, (long)part, LOADED * PAGE, 3, PRIVATE | 16, file, PART), (long)part);
	memset(wrote, 0, sizeof(wrote));
	for (page = LOADED - 1; page > LOADED - 1 - 40 * 7; page -= 7) {
		*(volatile word *)(part + page * PAGE + 8) = (word)page;
		wrote[page] = 1;
	}
	pagemap = MUST(open_file("/proc/self/pagemap", 0));
	GIVES(copied_pages(pagemap, part, wrote, &beyond), 40);
	GIVES(beyond, 0);
	for (page = 0; page < LOADED; page++)
		for (byte = 0; byte < PAGE; byte++) {
			if (wrote[page] && byte >= 8 && byte < 16)
				continue;
			CHECK(part[page * PAGE + byte] == filled(PART + page * PAGE + byte));
		}
	for (page = LOADED - 1; page > LOADED - 1 - 40 * 7; page -= 7)
		CHECK(*(volatile word *)(part + page * PAGE + 8) == (word)page);
	close_file(pagemap);
	close_file(file);
	MUST(call(MUNMAP, (long)base, LOADED_LENGTH, 0, 0, 0, 0));
}

/*
 * nfr4_the_pages_that_a_linker_writes_come_before_it_writes_there: with a table that the kernel knows, pages are
 * there before they are written, and none that is not written. A file without one has a page copied for each write.
 * All of them are one file that is made anew and mapped where it was before, so what the kernel knew of the one there,
 * also that it had no table, is not to be taken for what it is now. Each is loaded twice for that.
 */
static void is_loaded(void)
{
	static const long counts[] = { 12, 80, 320, LOADED };
	unsigned int which;
	long early, file, took[4];

	MUST(call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0));
	for (which = 0; which < sizeof(counts) / sizeof(*counts); which++) {
		long count = counts[which], turn;

		for (turn = 0; turn < 4; turn++) {
			int packed = turn < 2 ? 0 : (int)turn - 1;

			/* Without a table, with one, with a packed one, and with one that has Android's number. */
			file = make_loaded("/data/loaded", count, packed, turn != 0);
			for (int again = 0; again < 2; again++) {
				took[turn] = loads(file, count, packed, &early);
				if ((early > 0) == (turn > 0))
					continue;
				say_number("plain: pages that came early: ", early);
				say_number(", of ", count);
				say_number(", file ", turn);
				say_number(", loaded before ", again);
				say(" times\n");
				CHECK(0);
			}
			close_file(file);
		}
		say_number("plain: a linker writes to ", count);
		say_number(" pages of a file in ", took[0]);
		say_number(" us where the kernel knows no table, in ", took[1]);
		say_number(" us with one, in ", took[2]);
		say_number(" us with a packed one, and in ", took[3]);
		say(" us with Android's\n");
	}
	for (which = 0; which < WRONGS; which++)
		is_misled(which);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/loaded", 0, 0, 0, 0));
	MUST(call(UMOUNT, (long)"/proc", 0, 0, 0, 0, 0));
}

/* How many of the `pages` pages from `at` on the program has. */
static long has_there(const char *at, long pages)
{
	static unsigned char is[4096];
	long page, sum = 0;

	CHECK(pages <= (long)sizeof(is));
	MUST(call(MINCORE, (long)at, pages * PAGE, (long)is, 0, 0, 0));
	for (page = 0; page < pages; page++)
		sum += is[page] & 1;
	return sum;
}

/*
 * A file of `pieces` pieces that no program had in its memory yet, and whose pages each begin with their number, from 1
 * on. One that a program had stays shown, and the next one that goes about in it has more of it at once: goes_about().
 */
static long numbered(const char *path, long pieces)
{
	const long each = PIECE / PAGE;
	long file = MUST(open_file(path, READ_WRITE | MADE | EMPTIED)), at, page;

	for (at = 0; at < pieces; at++) {
		for (page = 0; page < each; page++)
			*(long *)(bytes + page * PAGE) = at * each + page + 1;
		GIVES(call(PWRITE, file, (long)bytes, PIECE, at * PIECE, 0, 0), PIECE);
	}
	return file;
}

static void no_more(long file, const char *path)
{
	close_file(file);
	MUST(call(UNLINKAT, AT_CWD, (long)path, 0, 0, 0, 0));
}

/*
 * A program that reads a file in its memory from one end to the other gets more of it at once, the longer it
 * does (arch/hosted/mm/walks.c). One that reads here and there, and one that runs a file, get the 64 KiB
 * around what they touch and no more. All find what the file holds.
 */
static void check_in_order(void)
{
	const long all = 16 * MIB, pieces = all / PIECE, each = PIECE / PAGE;
	long file = numbered("/data/long", pieces), at, most = 0;
	char *shown;

	shown = map(file, all, PRIVATE);
	for (at = 0; at < pieces; at += 3)
		GIVES(*(volatile long *)(shown + at * PIECE + 5 * PAGE), at * each + 6);
	GIVES(has_there(shown, all / PAGE), (pieces + 2) / 3 * each);
	MUST(call(MUNMAP, (long)shown, all, 0, 0, 0, 0));

	no_more(file, "/data/long");
	file = numbered("/data/long", pieces);
	shown = (char *)MUST(call(MMAP, 0, all, 5, PRIVATE, file, 0));
	for (at = 0; at < pieces / 2; at++)
		GIVES(*(volatile long *)(shown + at * PIECE), at * each + 1);
	GIVES(has_there(shown, all / PAGE), pieces / 2 * each);
	MUST(call(MUNMAP, (long)shown, all, 0, 0, 0, 0));
	no_more(file, "/data/long");
	file = numbered("/data/long", pieces);

	shown = map(file, all, PRIVATE);
	for (at = 0; at < all / PAGE; at++) {
		GIVES(*(volatile long *)(shown + at * PAGE), at + 1);
		if (at % each == 0 && at < all / PAGE / 2) {
			long more = has_there(shown, all / PAGE) - at - each;

			CHECK(more >= 0 && more <= at / 4 + each && more <= 2 * MIB / PAGE);
			most = more > most ? more : most;
		}
	}
	CHECK(most);
	say_number("plain: of a file that was read in order at most ", most * 4);
	say(" KiB came before they were read\n");
	MUST(call(MUNMAP, (long)shown, all, 0, 0, 0, 0));
	no_more(file, "/data/long");
}

/* write() and the pages of a program are the same bytes, and a file is as long as it says. */
static void check_one_copy(void)
{
	long file = MUST(open_file("/data/one", READ_WRITE | MADE)), at;
	char *shown, *own;

	put(file, 0, 'a', 3 * PAGE + 100);
	GIVES(about(file).size, 3 * PAGE + 100);
	GIVES(about(file).blocks, 4 * PAGE / 512);
	shown = map(file, 4 * PAGE, SHARED);
	CHECK(shown[0] == 'a' && shown[3 * PAGE + 99] == 'a' && !shown[3 * PAGE + 100]);
	put(file, PAGE + 20, 'b', 10);
	CHECK(shown[PAGE + 19] == 'a' && shown[PAGE + 20] == 'b' && shown[PAGE + 30] == 'a');
	shown[2 * PAGE + 5] = 'c';
	CHECK(holds(file, 2 * PAGE + 5, 'c', 1) && holds(file, 2 * PAGE + 6, 'a', 10));
	/* What a program wrote after the end is not the file's, also once the file is longer. */
	shown[3 * PAGE + 200] = 'x';
	put(file, 3 * PAGE + 300, 'd', 1);
	CHECK(holds(file, 3 * PAGE + 100, 0, 200) && holds(file, 3 * PAGE + 300, 'd', 1));
	/* A sync takes the pages away, and the next touch brings them back. */
	MUST(call(FSYNC, file, 0, 0, 0, 0, 0));
	CHECK(shown[2 * PAGE + 5] == 'c');
	shown[0] = 'e';
	MUST(call(FSYNC, file, 0, 0, 0, 0, 0));
	CHECK(holds(file, 0, 'e', 1));
	/* A copy of its own is not the file's. */
	own = map(file, PAGE, PRIVATE);
	own[0] = 'z';
	CHECK(shown[0] == 'e' && holds(file, 0, 'e', 1));
	MUST(call(MUNMAP, (long)own, PAGE, 0, 0, 0, 0));
	/* Cut while it is in memory, and longer again: what was cut off is gone. */
	MUST(call(FTRUNCATE, file, PAGE + 10, 0, 0, 0, 0));
	GIVES(about(file).size, PAGE + 10);
	CHECK(shown[PAGE + 9] == 'a' && !shown[PAGE + 10]);
	MUST(call(FTRUNCATE, file, 3 * PAGE, 0, 0, 0, 0));
	CHECK(holds(file, PAGE + 10, 0, 2 * PAGE - 10));
	for (at = PAGE + 10; at < 3 * PAGE; at++)
		CHECK(!shown[at]);
	MUST(call(MUNMAP, (long)shown, 4 * PAGE, 0, 0, 0, 0));
	close_file(file);
}

/* What hosted_data says of itself behind `name`, in what /proc has of the mounts. */
static long told(const char *name)
{
	static char text[4 * PAGE];
	long file = MUST(open_file("/proc/self/mountstats", 0)), length = 0, got, at, value = 0;
	word letters = 0;

	while ((got = MUST(call(PREAD, file, (long)text + length, (long)sizeof(text) - length, length, 0, 0))))
		length += got;
	close_file(file);
	while (name[letters])
		letters++;
	for (at = 0; at + (long)letters < length; at++) {
		word same = 0;

		while (same < letters && text[at + (long)same] == name[same])
			same++;
		if (same == letters)
			break;
	}
	CHECK(at + (long)letters < length);
	for (at += (long)letters; at < length && text[at] >= '0' && text[at] <= '9'; at++)
		value = value * 10 + text[at] - '0';
	return value;
}

/* -------- programs that are started again and again -------- */

/* As long as runc and containerd's shim are, in pieces of 64 KiB. */
#define RUNC 176L
#define SHIM 128L

/*
 * One start of the program at `path`, of `pieces` pieces: a process of its own that maps it, reads something in each
 * piece, writes to 40 of the last pages, as such programs do, and ends. How long all of that took.
 */
static long starts(const char *path, long pieces, char letter)
{
	long took = -micros(), made, at, status = 0;

	/* SIGCHLD */
	made = MUST(call(CLONE, 17, 0, 0, 0, 0, 0));
	if (!made) {
		long file = MUST(open_file(path, 0));
		/* To be read and run, but for the last five pieces, which it writes to. */
		volatile char *code = (volatile char *)MUST(call(MMAP, 0, pieces * PIECE, 5, PRIVATE, file, 0));
		volatile char *own = code + (pieces - 5) * PIECE;
		int right = 1;

		MUST(call(MMAP, (long)own, 5 * PIECE, 3, PRIVATE | 16, file, (pieces - 5) * PIECE));
		for (at = 0; at < pieces; at++)
			right &= code[at * PIECE + 77] == (char)(letter + at % 20);
		for (at = 0; at < 40; at++)
			own[at * 2 * PAGE] = 1;
		for (;;)
			call(EXIT_ALL, !right, 0, 0, 0, 0, 0);
	}
	GIVES(call(WAIT, made, (long)&status, 0, 0, 0, 0), made);
	GIVES((int)status, 0);
	return took + micros();
}

/* How many of the `pages` pages from `at` on, 512 at the most, are in the program's tables. */
static long mapped_pages(const char *at, long pages)
{
	static word entries[512];
	long file = MUST(open_file("/proc/self/pagemap", 0)), page, sum = 0;

	CHECK(pages <= 512);
	GIVES(call(PREAD, file, (long)entries, pages * 8, (long)at / PAGE * 8, 0, 0), pages * 8);
	for (page = 0; page < pages; page++)
		sum += entries[page] >> 63;
	close_file(file);
	return sum;
}

/*
 * nfr4_a_program_that_goes_about_in_its_file_has_all_of_it: one that looks at a place or two of 2 MiB has the 64 KiB
 * around each and no more. One that looks everywhere may have the rest of it at once, and finds its bytes there.
 */
static void goes_about(void)
{
	long file = MUST(open_file("/data/runc", 0)), turn, at;
	char *whole = map(file, RUNC * PIECE, PRIVATE);
	/* The first page of 2 MiB that are in one table. */
	long first = (2 * MIB - ((long)whole & (2 * MIB - 1))) % (2 * MIB) / PAGE;
	volatile char *part = whole + first * PAGE;

#define HAS(page)	(part[(page) * PAGE + 9] == (char)('a' + (first + (page)) / 16 % 20))
	CHECK(HAS(3 * 16));
	CHECK(mapped_pages((char *)part, 512) <= 16);
	CHECK(HAS(20 * 16));
	CHECK(mapped_pages((char *)part, 512) <= 32);
	for (turn = 0; turn < 32; turn++) {
		CHECK(HAS((turn * 13 + 3) % 32 * 16));
		if (turn == 9)
			say_number("plain: a program looked at 10 of 32 pieces of a file, and has pages: ",
				   mapped_pages((char *)part, 512));
	}
	say("\n");
	for (at = 0; at < 512; at++)
		CHECK(HAS(at));
	CHECK(mapped_pages((char *)part, 512) == 512);
#undef HAS
	MUST(call(MUNMAP, (long)whole, RUNC * PIECE, 0, 0, 0, 0));
	close_file(file);
}

static void make_program(const char *path, long pieces, char letter)
{
	long file = MUST(open_file(path, READ_WRITE | MADE | EMPTIED)), at;

	for (at = 0; at < pieces; at++)
		put(file, at * PIECE, (char)(letter + at % 20), PIECE);
	close_file(file);
}

/*
 * nfr4_a_program_that_is_started_again_has_its_file_shown_once: docker run starts runc four times and the shim three,
 * in this order. The host is asked for each piece of their files the first time and not again. What is changed of
 * such a file meanwhile is what the next program has.
 */
static void starts_again(void)
{
	static const char order[] = "ssrrrsr";
	long asked, round, at, took, first = 0, least = 0, file;
	char *shown;

	MUST(call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0));
	make_program("/data/runc", RUNC, 'a');
	make_program("/data/shim", SHIM, 'A');
	asked = told("shown ");
	for (round = 0; round < 6; round++) {
		took = 0;
		for (at = 0; order[at]; at++)
			took += order[at] == 'r' ? starts("/data/runc", RUNC, 'a') : starts("/data/shim", SHIM, 'A');
		if (!round)
			first = took;
		else if (round == 1 || took < least)
			least = took;
		GIVES(told("shown ") - asked, RUNC + SHIM);
	}
	say_number("plain: runc four times and the shim three, each a process of its own, in ", first);
	say_number(" us the first time and in ", least);
	say(" us after that\n");
	goes_about();

	/* A write is there for the next one, and so is an end that moved. */
	file = MUST(open_file("/data/shim", READ_WRITE));
	put(file, 3 * PIECE, '!', PIECE);
	shown = map(file, 4 * PIECE, PRIVATE);
	CHECK(shown[3 * PIECE + 5] == '!' && shown[5] == 'A');
	MUST(call(MUNMAP, (long)shown, 4 * PIECE, 0, 0, 0, 0));
	MUST(call(FTRUNCATE, file, PIECE + 10, 0, 0, 0, 0));
	MUST(call(FTRUNCATE, file, 4 * PIECE, 0, 0, 0, 0));
	shown = map(file, 4 * PIECE, PRIVATE);
	CHECK(shown[PIECE + 9] == 'B' && !shown[PIECE + 10] && !shown[3 * PIECE + 5]);
	MUST(call(MUNMAP, (long)shown, 4 * PIECE, 0, 0, 0, 0));
	/* One that is longer by a write has the new part shown too. */
	put(file, 4 * PIECE, '?', PAGE);
	shown = map(file, 5 * PIECE, PRIVATE);
	CHECK(shown[4 * PIECE + 5] == '?');
	MUST(call(MUNMAP, (long)shown, 5 * PIECE, 0, 0, 0, 0));
	/* One that is written in memory, after it stayed. */
	shown = map(file, 4 * PIECE, SHARED);
	shown[2 * PIECE] = '#';
	MUST(call(MUNMAP, (long)shown, 4 * PIECE, 0, 0, 0, 0));
	GIVES(call(PREAD, file, (long)bytes, 1, 2 * PIECE, 0, 0), 1);
	CHECK(bytes[0] == '#');
	close_file(file);

	/* Not more than 1024 pieces stay: the files that were used the longest ago go. */
	CHECK(told(" stay ") >= RUNC);
	file = MUST(open_file("/data/many", READ_WRITE | MADE | EMPTIED));
	MUST(call(FTRUNCATE, file, 1000 * PIECE, 0, 0, 0, 0));
	shown = map(file, 1000 * PIECE, PRIVATE);
	for (at = 0; at < 1000; at++)
		CHECK(!((volatile char *)shown)[at * PIECE]);
	MUST(call(MUNMAP, (long)shown, 1000 * PIECE, 0, 0, 0, 0));
	for (at = 0; told(" stay ") > 1024; at++) {
		const long moment[2] = { 0, 10000000 };

		CHECK(at < 1000);
		call(NANOSLEEP, (long)moment, 0, 0, 0, 0, 0);
	}
	/* What went is shown again when it is used. */
	asked = told("shown ");
	starts("/data/runc", RUNC, 'a');
	GIVES(told("shown ") - asked, RUNC);
	/* A file that is no more is shown to nobody. */
	close_file(file);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/many", 0, 0, 0, 0));
	CHECK(told(" stay ") < 1000);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/runc", 0, 0, 0, 0));
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/shim", 0, 0, 0, 0));
	MUST(call(UMOUNT, (long)"/proc", 0, 0, 0, 0, 0));
}

/*
 * x_fr33_threads_find_what_another_one_wrote_to_a_files_page
 *
 * Two threads have read the pages of a file, and each writes a byte to every one in turn. The other one finds it there
 * as soon as it is told, with the rest of the page as the file has it, and the file stays as it was.
 */
#define BOTH_PIECES 4L
#define BOTH_PAGES (BOTH_PIECES * PIECE / PAGE)
/* CLONE_VM, FS, FILES, SIGHAND, THREAD, SYSVSEM and CHILD_CLEARTID */
#define THREAD 0x250f00

long thread(long flags, void *stack, unsigned int *number);

struct writer {
	unsigned int number;
	long turn;
	char *pages;
	/* Whether something was not there. The thread that makes the other one says it. */
	long wrong;
};

static void until_turn(const long *turn, long is)
{
	while (__atomic_load_n(turn, __ATOMIC_ACQUIRE) != is)
		;
}

static long is_both(const volatile char *page, char of, char first, char second)
{
	long at;

	for (at = 0; at < PAGE; at++)
		if (page[at] != (at == 9 ? first : at == PAGE - 9 ? second : of))
			return 0;
	return 1;
}

void thread_runs(struct writer *writer);
void thread_runs(struct writer *writer)
{
	long page;

	for (page = 0; page < BOTH_PAGES; page++) {
		volatile char *at = writer->pages + page * PAGE;
		char of = (char)('a' + page * PAGE / PIECE);

		until_turn(&writer->turn, page * 4);
		writer->wrong += !is_both(at, of, of, of);
		__atomic_store_n(&writer->turn, page * 4 + 1, __ATOMIC_RELEASE);
		until_turn(&writer->turn, page * 4 + 2);
		writer->wrong += !is_both(at, of, '#', of);
		at[PAGE - 9] = '!';
		__atomic_store_n(&writer->turn, page * 4 + 3, __ATOMIC_RELEASE);
	}
	for (;;)
		call(EXIT, 0, 0, 0, 0, 0, 0);
}

static void threads_write(void)
{
	static struct writer writer;
	static word stack[PAGE / 8] __attribute__((aligned(4096)));
	long file, page, round;

	make_program("/data/both", BOTH_PIECES, 'a');
	file = MUST(open_file("/data/both", 0));
	for (round = 0; round < 20; round++) {
		/* PROT_READ | PROT_WRITE */
		writer.pages = (char *)MUST(call(MMAP, 0, BOTH_PIECES * PIECE, 3, PRIVATE, file, 0));
		writer.turn = 0;
		writer.number = 1;
		stack[PAGE / 8 - 8] = (word)&writer;
		MUST(thread(THREAD, &stack[PAGE / 8 - 8], &writer.number));
		for (page = 0; page < BOTH_PAGES; page++) {
			volatile char *at = writer.pages + page * PAGE;
			char of = (char)('a' + page * PAGE / PIECE);

			until_turn(&writer.turn, page * 4 + 1);
			at[9] = '#';
			__atomic_store_n(&writer.turn, page * 4 + 2, __ATOMIC_RELEASE);
			until_turn(&writer.turn, page * 4 + 3);
			CHECK(is_both(at, of, '#', '!'));
			__atomic_store_n(&writer.turn, page * 4 + 4, __ATOMIC_RELEASE);
		}
		/* The kernel writes 0 there once the thread is over, and its stack with it. */
		while (__atomic_load_n(&writer.number, __ATOMIC_ACQUIRE))
			;
		GIVES(writer.wrong, 0);
		MUST(call(MUNMAP, (long)writer.pages, BOTH_PIECES * PIECE, 0, 0, 0, 0));
	}
	writer.pages = (char *)MUST(call(MMAP, 0, BOTH_PIECES * PIECE, 1, PRIVATE, file, 0));
	for (page = 0; page < BOTH_PAGES; page++)
		CHECK(is_both(writer.pages + page * PAGE, (char)('a' + page * PAGE / PIECE),
			      (char)('a' + page * PAGE / PIECE), (char)('a' + page * PAGE / PIECE)));
	MUST(call(MUNMAP, (long)writer.pages, BOTH_PIECES * PIECE, 0, 0, 0, 0));
	close_file(file);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/both", 0, 0, 0, 0));
}

#define LARGE MIB

/* Whether `at` holds the file check_large() made: its pieces have a letter each. */
static int is_large(const char *at, long length)
{
	long place;

	for (place = 0; place < length; place++)
		if (at[place] != 'A' + place / PIECE)
			return 0;
	return 1;
}

/*
 * Large reads: into memory that something holds in the kernel's they go straight, and past the host's cache
 * when that is asked for and the host's disk has all of the file. Whichever way it is, a read gives what the
 * file holds.
 */
static void check_large(void)
{
	struct { char *at; long length; } held;
	long file, past_cache, at, ring, straight, past;
	word about_ring[15] = { 0 };
	char *into, *shown;

	call(MKDIRAT, AT_CWD, (long)"/proc", 0755, 0, 0, 0);
	MUST(call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0));
	file = MUST(open_file("/data/large", READ_WRITE | MADE));
	for (at = 0; at < LARGE; at += PIECE)
		put(file, at, (char)('A' + at / PIECE), PIECE);
	put(file, LARGE, 'x', 100);
	MUST(call(FSYNC, file, 0, 0, 0, 0, 0));
	past_cache = MUST(open_file("/data/large", PAST_CACHE));
	into = (char *)MUST(call(MMAP, 0, 2 * LARGE, 3, PRIVATE | 0x20, -1, 0));
	straight = told(" straight ");
	past = told(" past ");
	/* Memory of the program's own. */
	GIVES(call(PREAD, past_cache, (long)into, 2 * LARGE, 0, 0, 0), LARGE + 100);
	CHECK(is_large(into, LARGE) && into[LARGE] == 'x' && into[LARGE + 99] == 'x' && !into[LARGE + 100]);
	CHECK(told(" past ") > past);
	GIVES(told(" straight "), straight);
	/* The ring holds it from here on. */
	ring = MUST(call(RING_SETUP, 1, (long)about_ring, 0, 0, 0, 0));
	held.at = into;
	held.length = 2 * LARGE;
	MUST(call(RING_REGISTER, ring, 0, (long)&held, 1, 0, 0));
	memset(into, 0, 2 * LARGE);
	past = told(" past ");
	GIVES(call(PREAD, file, (long)into, 2 * LARGE, 0, 0, 0), LARGE + 100);
	CHECK(is_large(into, LARGE) && into[LARGE] == 'x' && into[LARGE + 99] == 'x' && !into[LARGE + 100]);
	CHECK(told(" straight ") > straight);
	GIVES(told(" past "), past);
	/* From the middle of a page into the middle of one. */
	memset(into, 0, 2 * LARGE);
	GIVES(call(PREAD, file, (long)into + 10, LARGE - 3, 3, 0, 0), LARGE - 3);
	CHECK(!into[9] && into[10] == 'A' && into[10 + PIECE - 4] == 'A' && into[10 + PIECE - 3] == 'B' &&
	      into[LARGE + 6] == 'A' + LARGE / PIECE - 1 && !into[LARGE + 7]);
	memset(into, 0, 2 * LARGE);
	straight = told(" straight ");
	GIVES(call(PREAD, past_cache, (long)into, 2 * LARGE, 0, 0, 0), LARGE + 100);
	CHECK(is_large(into, LARGE) && into[LARGE] == 'x' && into[LARGE + 99] == 'x' && !into[LARGE + 100]);
	CHECK(told(" straight ") > straight && told(" past ") > past);
	/* What was only just written, in either way. */
	put(file, PIECE + 5, 'z', 1);
	GIVES(call(PREAD, past_cache, (long)into, LARGE, 0, 0, 0), LARGE);
	CHECK(into[PIECE + 4] == 'B' && into[PIECE + 5] == 'z' && into[PIECE + 6] == 'B');
	shown = map(file, LARGE, SHARED);
	shown[2 * PIECE + 5] = 'y';
	GIVES(call(PREAD, past_cache, (long)into, LARGE, 0, 0, 0), LARGE);
	CHECK(into[PIECE + 5] == 'z' && into[2 * PIECE + 5] == 'y' && into[2 * PIECE + 6] == 'C');
	MUST(call(FSYNC, file, 0, 0, 0, 0, 0));
	past = told(" past ");
	memset(into, 0, LARGE);
	GIVES(call(PREAD, past_cache, (long)into, LARGE, 0, 0, 0), LARGE);
	CHECK(into[PIECE + 5] == 'z' && into[2 * PIECE + 5] == 'y' && into[LARGE - 1] == 'P');
	CHECK(told(" past ") > past);
	MUST(call(MUNMAP, (long)shown, LARGE, 0, 0, 0, 0));
	/* A file that is cut after it was read so. */
	MUST(call(FTRUNCATE, file, PIECE, 0, 0, 0, 0));
	GIVES(call(PREAD, past_cache, (long)into, LARGE, 0, 0, 0), PIECE);
	close_file(ring);
	close_file(past_cache);
	close_file(file);
	MUST(call(MUNMAP, (long)into, 2 * LARGE, 0, 0, 0, 0));
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/large", 0, 0, 0, 0));
	MUST(call(UMOUNT, (long)"/proc", 0, 0, 0, 0, 0));
}

/* struct hosted_link_file, and HOSTED_LINK_CONNECT and HOSTED_LINK_LEND_FILE. */
struct loan {
	word address, length, key[2], least, lent;
};
#define CONNECT 0x48d0L
#define LEND_FILE 0xc03048d3L

/* The number of the device `name` among the kernel's (/proc/misc), or -1. */
static long device_number(const char *name)
{
	static char text[PAGE];
	long file = MUST(open_file("/proc/misc", 0)), length = MUST(call(READ, file, (long)text, sizeof(text), 0, 0, 0));
	long at = 0;

	close_file(file);
	while (at < length) {
		long number = 0, same = 0;

		while (at < length && text[at] == ' ')
			at++;
		while (at < length && text[at] >= '0' && text[at] <= '9')
			number = number * 10 + text[at++] - '0';
		at++;
		while (at + same < length && name[same] && text[at + same] == name[same])
			same++;
		if (!name[same] && at + same < length && text[at + same] == '\n')
			return number;
		while (at < length && text[at++] != '\n')
			;
	}
	return -1;
}

static void hear(long link, void *to, long length)
{
	long got = 0;

	while (got < length) {
		long more = MUST(call(READ, link, (long)to + got, length - got, 0, 0, 0));

		CHECK(more);
		got += more;
	}
}

/*
 * Lends what is at `at`: `alike` bytes from there are alike, and the host's program reads just what is there if
 * they are `lent`.
 */
static void lends(long link, const char *at, long length, long least, long alike, int lent)
{
	struct loan loan = { (word)at, (word)length, { 11, 22 }, (word)least, 7 };
	word heard[3], sum = 0;
	long place;

	GIVES(call(IOCTL, link, LEND_FILE, (long)&loan, 0, 0, 0), 0);
	GIVES(loan.length, alike);
	GIVES(loan.lent, lent);
	if (!lent)
		return;
	hear(link, heard, sizeof(heard));
	GIVES(heard[0], alike);
	CHECK(heard[2] == (word)at);
	for (place = 0; place < alike; place++)
		sum += (word)(unsigned char)at[place] * (word)(place % 251 + 1);
	CHECK(heard[1] == sum);
}

/*
 * What a program has of a file in its memory is lent to the host as the file, up to where the program wrote or
 * the file ends (net/link_file.c). Only a host with a program that borrows files is asked (Windows).
 */
static void check_lent(void)
{
	static const word key[2] = { 11, 22 };
	struct loan loan = { 0 };
	long number, device, link, file, at;
	char *own, *shown, answer;

	MUST(call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0));
	number = device_number("host-borrow");
	MUST(call(UMOUNT, (long)"/proc", 0, 0, 0, 0, 0));
	if (number < 0) {
		say("plain: no program of the host borrows files here\n");
		return;
	}
	MUST(call(MKNODAT, AT_CWD, (long)"/dev/host-borrow", 0020600, 10 << 8 | (number & 0xff) | (number & ~0xffL) << 12,
		  0, 0));
	device = MUST(open_file("/dev/host-borrow", READ_WRITE));
	link = MUST(call(IOCTL, device, CONNECT, 0, 0, 0, 0));
	GIVES(call(WRITE, link, (long)key, sizeof(key), 0, 0, 0), sizeof(key));
	hear(link, &answer, 1);
	file = MUST(open_file("/data/lent", READ_WRITE | MADE));
	for (at = 0; at < LARGE; at += PIECE)
		put(file, at, (char)('A' + at / PIECE), PIECE);
	put(file, LARGE, 'x', 100);
	/* Not on the disk yet, and then on it. */
	own = map(file, 2 * LARGE, PRIVATE);
	lends(link, own + 10, LARGE, 1, LARGE, 1);
	MUST(call(FSYNC, file, 0, 0, 0, 0, 0));
	lends(link, own + 10, LARGE, 1, LARGE, 1);
	/* Up to the end of the file, and what is after it. */
	lends(link, own + PAGE - 1, LARGE + PAGE, 1, LARGE + 100 - PAGE + 1, 1);
	lends(link, own + LARGE + 100, 10, 1, 10, 0);
	/* A page that the program wrote is its own, and so are two of them. */
	own[5 * PAGE + 1] = 'z';
	lends(link, own, LARGE, 1, 5 * PAGE, 1);
	lends(link, own, LARGE, 6 * PAGE, 5 * PAGE, 0);
	lends(link, own + 5 * PAGE, LARGE, 1, PAGE, 0);
	own[6 * PAGE] = 'z';
	lends(link, own + 5 * PAGE + 7, LARGE, 1, 2 * PAGE - 7, 0);
	lends(link, own + 7 * PAGE, LARGE - 7 * PAGE, 1, LARGE - 7 * PAGE, 1);
	/* What a program writes to the file in its memory is lent with it. */
	shown = map(file, LARGE, SHARED);
	shown[9 * PAGE + 9] = 'y';
	CHECK(own[9 * PAGE + 9] == 'y');
	lends(link, shown, LARGE, 1, LARGE, 1);
	MUST(call(MUNMAP, (long)shown, LARGE, 0, 0, 0, 0));
	/* The memory is the file's still when nobody has it open and it has no name. */
	close_file(file);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/lent", 0, 0, 0, 0));
	lends(link, own + 8 * PAGE, LARGE / 2, 1, LARGE / 2, 1);
	MUST(call(MUNMAP, (long)own, 2 * LARGE, 0, 0, 0, 0));
	loan.address = (word)own;
	loan.length = PAGE;
	GIVES(call(IOCTL, link, LEND_FILE, (long)&loan, 0, 0, 0), -14);
	/* Memory of no file, and a file that may not be read there. */
	own = (char *)MUST(call(MMAP, 0, PIECE, 3, PRIVATE | 0x20, -1, 0));
	lends(link, own, PIECE, 1, PIECE, 0);
	MUST(call(MUNMAP, (long)own, PIECE, 0, 0, 0, 0));
	file = MUST(open_file("/data/lent", READ_WRITE | MADE));
	put(file, 0, 'a', PAGE);
	own = (char *)MUST(call(MMAP, 0, PAGE, 0, PRIVATE, file, 0));
	lends(link, own, PAGE, 1, PAGE, 0);
	MUST(call(MUNMAP, (long)own, PAGE, 0, 0, 0, 0));
	close_file(file);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/lent", 0, 0, 0, 0));
	close_file(link);
	close_file(device);
	say("plain: a program of the host read the files that were lent to it\n");
}

static void check_times(void)
{
	long file = MUST(open_file("/data/times", READ_WRITE | MADE)), times[4] = { 1000, 5, 2000, 7 };
	struct about before;

	put(file, 0, 't', 100);
	MUST(call(UTIMENSAT, file, 0, (long)times, 0, 0, 0));
	before = about(file);
	/* ext4 has the length only now, and that is no change of the file. */
	MUST(call(FSYNC, file, 0, 0, 0, 0, 0));
	GIVES(about(file).written[0], 2000);
	GIVES(about(file).written[1], 7);
	GIVES(about(file).changed[1], before.changed[1]);
	close_file(file);
}

static void check_holes(void)
{
	long file = MUST(open_file("/data/holes", READ_WRITE | MADE)), at;
	char *shown;

	put(file, 0, 'h', PAGE);
	put(file, 8 * MIB, 'i', PAGE);
	GIVES(about(file).size, 8 * MIB + PAGE);
	/* The host may count what is beside a hole in pieces of its own as no hole. */
	CHECK(about(file).blocks <= 4 * PIECE / 512);
	GIVES(call(LSEEK, file, 0, SEEK_DATA, 0, 0, 0), 0);
	at = call(LSEEK, file, 0, SEEK_HOLE, 0, 0, 0);
	CHECK(at >= PAGE && at <= PIECE);
	at = call(LSEEK, file, at, SEEK_DATA, 0, 0, 0);
	CHECK(at > 8 * MIB - PIECE && at <= 8 * MIB);
	GIVES(call(LSEEK, file, 8 * MIB, SEEK_HOLE, 0, 0, 0), 8 * MIB + PAGE);
	GIVES(call(LSEEK, file, 8 * MIB + PAGE, SEEK_DATA, 0, 0, 0), -ENXIO);
	/* Written, and looked for before any disk has it. */
	put(file, 4 * MIB + 10, 'j', 10);
	at = call(LSEEK, file, 4 * MIB, SEEK_DATA, 0, 0, 0);
	CHECK(at >= 4 * MIB && at <= 4 * MIB + 10);
	/* A program writes into the hole in its memory, beside what write() put there. */
	put(file, 6 * MIB + 10, 'j', 10);
	shown = map(file, 8 * MIB, SHARED);
	shown[6 * MIB + PAGE] = 'k';
	shown[2 * MIB] = 'l';
	CHECK(shown[6 * MIB + 10] == 'j' && !shown[6 * MIB + 9]);
	CHECK(holds(file, 6 * MIB + 10, 'j', 10) && holds(file, 6 * MIB + PAGE, 'k', 1));
	GIVES(call(LSEEK, file, 2 * MIB, SEEK_DATA, 0, 0, 0), 2 * MIB);
	CHECK(shown[2 * MIB] == 'l');
	/* A hole of any bytes, and what is around it stays. */
	put(file, MIB, 'm', 2 * PIECE);
	MUST(call(FALLOCATE, file, PUNCH_HOLE, MIB + 100, PIECE + PAGE, 0, 0));
	CHECK(holds(file, MIB, 'm', 100) && holds(file, MIB + 100, 0, PIECE + PAGE));
	CHECK(holds(file, MIB + 100 + PIECE + PAGE, 'm', PIECE - PAGE - 100));
	MUST(call(FALLOCATE, file, ZERO_RANGE | KEEP_SIZE, MIB + 10, 50, 0, 0));
	CHECK(holds(file, MIB, 'm', 10) && holds(file, MIB + 10, 0, 50) && holds(file, MIB + 60, 'm', 40));
	GIVES(call(FALLOCATE, file, COLLAPSE, 0, PAGE, 0, 0), -EOPNOTSUPP);
	MUST(call(MUNMAP, (long)shown, 8 * MIB, 0, 0, 0, 0));
	/* Longer without a byte written takes no room. */
	MUST(call(FTRUNCATE, file, 64 * MIB, 0, 0, 0, 0));
	CHECK(about(file).blocks <= 16 * PIECE / 512);
	CHECK(holds(file, 40 * MIB, 0, PAGE));
	close_file(file);
}

static void check_room(void)
{
	long file = MUST(open_file("/data/room", READ_WRITE | MADE));

	put(file, 0, 'r', 100);
	MUST(call(FALLOCATE, file, KEEP_SIZE, 0, 4 * MIB, 0, 0));
	GIVES(about(file).size, 100);
	CHECK(about(file).blocks >= 4 * MIB / 512);
	put(file, 100, 's', PAGE);
	GIVES(about(file).size, 100 + PAGE);
	CHECK(holds(file, 0, 'r', 100) && holds(file, 100, 's', PAGE));
	MUST(call(FALLOCATE, file, 0, 0, MIB, 0, 0));
	GIVES(about(file).size, MIB);
	CHECK(holds(file, 100, 's', PAGE) && holds(file, 100 + PAGE, 0, MIB - 100 - PAGE));
	/* A cut gives back what was kept past the end. */
	MUST(call(FTRUNCATE, file, 100, 0, 0, 0, 0));
	MUST(call(FTRUNCATE, file, MIB, 0, 0, 0, 0));
	CHECK(holds(file, 0, 'r', 100) && holds(file, 100, 0, MIB - 100));
	close_file(file);
}

/* struct statfs, of which the kernel fills 120 bytes. */
struct space {
	long kind, block, blocks, free, available, files, files_free, rest[9];
};

static struct space space_of(const char *path)
{
	struct space says;

	MUST(call(STATFS, (long)path, (long)&says, 0, 0, 0, 0));
	return says;
}

static void check_space(void)
{
	struct space data = space_of("/data"), lower = space_of("/lower");

	/* The host's volume is larger than the ext4, and all of what is free there is the files'. */
	CHECK(data.blocks > lower.blocks);
	GIVES(data.available, data.free);
	CHECK(data.files_free > lower.files_free);
	say_number("plain: the volume has ", data.blocks / 256);
	say_number(" MiB, of which are free ", data.free / 256);
	say("\n");
}

static void check_handles(void)
{
	static struct {
		half size;
		int kind;
		char bytes[128];
	} handle = { 128, 0, { 0 } };
	long folder = MUST(open_file("/data", 0)), file;
	int mount = 0;

	make_folder("/data/inner");
	file = MUST(open_file("/data/inner/handle", READ_WRITE | MADE));
	put(file, 0, 'q', 10);
	close_file(file);
	MUST(call(NAME_TO_HANDLE, AT_CWD, (long)"/data/inner/handle", (long)&handle, (long)&mount, 0, 0));
	file = MUST(call(OPEN_BY_HANDLE, folder, (long)&handle, READ_WRITE, 0, 0, 0));
	CHECK(holds(file, 0, 'q', 10));
	put(file, 10, 'q', 10);
	close_file(file);
	handle.size = 128;
	MUST(call(NAME_TO_HANDLE, AT_CWD, (long)"/data/inner", (long)&handle, (long)&mount, 0, 0));
	close_file(MUST(call(OPEN_BY_HANDLE, folder, (long)&handle, 0, 0, 0, 0)));
	close_file(folder);
	file = MUST(open_file("/data/inner/handle", READ_WRITE));
	GIVES(about(file).size, 20);
	close_file(file);
}

/* What the folder `path` says that the file `name` in it is, or -1 when it does not have it. */
static long listed(const char *path, const char *name)
{
	long folder = MUST(open_file(path, 0)), got, at, found = -1;

	while ((got = MUST(call(GETDENTS, folder, (long)bytes, sizeof(bytes), 0, 0, 0))) > 0)
		for (at = 0; at < got; at += *(unsigned short *)(bytes + at + 16)) {
			const char *own = bytes + at + 19;
			word same = 0;

			while (own[same] && own[same] == name[same])
				same++;
			if (own[same] == name[same])
				found = (unsigned char)bytes[at + 18];
		}
	close_file(folder);
	return found;
}

/* A file from below that is gone from `name` in the overlayfs: the device 0:0 has its name above. */
static void is_covered(const char *name, const char *over, const char *upper)
{
	long file;

	GIVES(open_file(over, 0), -ENOENT);
	GIVES(listed("/over", name), -1);
	GIVES(listed("/data/upper", name), 2);	/* DT_CHR */
	file = MUST(open_file(upper, 010000000));	/* O_PATH */
	CHECK((about(file).mode & 0170000) == 0020000 && about(file).special == 0);
	close_file(file);
}

/* As a container has its files: made, copied up from below, renamed and deleted. */
/*
 * There is no fs-verity: its tree would be in the host's file, which holds just what the guest's does. Who
 * asks for it, as containerd does each time it starts, hears that from an ext4 without it as well.
 */
static void check_verity(void)
{
	static half how[32] = { 1, 1, PAGE };	/* its version, SHA-256 and the size of a block */
	long file = MUST(open_file("/data/verity", READ_WRITE | MADE));

	put(file, 0, 'v', PAGE);
	close_file(file);
	file = MUST(open_file("/data/verity", 0));
	GIVES(call(IOCTL, file, ENABLE_VERITY, (long)how, 0, 0, 0), -EOPNOTSUPP);
	GIVES(call(IOCTL, file, MEASURE_VERITY, (long)how, 0, 0, 0), -EOPNOTSUPP);
	GIVES(call(IOCTL, file, READ_VERITY_METADATA, (long)how, 0, 0, 0), -EOPNOTSUPP);
	CHECK(holds(file, 0, 'v', PAGE));
	close_file(file);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/verity", 0, 0, 0, 0));
}

/*
 * What goes through pipes into a file without a program's memory (splice, tee) is in the file, as the tee of
 * newer distributions writes. `path` is given its text and is looked at again once it was closed.
 */
static void put_through_pipes(const char *path, long length)
{
	int from[2], once[2], again[2];
	long file = MUST(open_file(path, READ_WRITE | MADE | EMPTIED)), null = MUST(open_file("/null", READ_WRITE));

	MUST(call(PIPE2, (long)from, 02000000, 0, 0, 0, 0));
	MUST(call(PIPE2, (long)once, 02000000, 0, 0, 0, 0));
	MUST(call(PIPE2, (long)again, 02000000, 0, 0, 0, 0));
	memset(bytes, 's', (word)length);
	GIVES(call(WRITE, from[1], (long)bytes, length, 0, 0, 0), length);
	GIVES(call(SPLICE, from[0], 0, once[1], 0, MIB, 0), length);
	GIVES(call(TEE, once[0], again[1], length, 0, 0, 0), length);
	GIVES(call(SPLICE, again[0], 0, null, 0, length, 0), length);
	GIVES(call(SPLICE, once[0], 0, file, 0, length, 0), length);
	GIVES(about(file).size, length);
	CHECK(holds(file, 0, 's', length));
	close_file(file);
	close_file(null);
	file = MUST(open_file(path, 0));
	CHECK(about(file).size == length && holds(file, 0, 's', length));
	close_file(file);
	for (int at = 0; at < 2; at++) {
		close_file(from[at]);
		close_file(once[at]);
		close_file(again[at]);
	}
}

static void check_pipes(const char *path)
{
	put_through_pipes(path, 150);
	put_through_pipes(path, 2 * PAGE + 7);
	put_through_pipes(path, 150);
}

/*
 * A package manager makes a folder under another name and renames it, and the overlayfs then looks for nothing
 * below it. A file that is there below at a later mount is seen once the mark is gone, and not before.
 */
static void check_added_later(void)
{
	const char *layers = "lowerdir=/data/added:/data/below,upperdir=/data/upper,workdir=/data/work";
	char value[8];

	make_folder("/data/added");
	make_folder("/data/below/share");
	MUST(call(MOUNT, (long)"overlay", (long)"/over", (long)"overlay", 0, (long)layers, 0));
	make_folder("/over/share/plain");
	GIVES(call(GETXATTR, (long)"/data/upper/share/plain", (long)"trusted.overlay.opaque", (long)value, 8, 0, 0), -ENODATA);
	make_folder("/over/share/package.new");
	MUST(call(RENAMEAT, AT_CWD, (long)"/over/share/package.new", AT_CWD, (long)"/over/share/package", 0, 0));
	close_file(MUST(open_file("/over/share/package/own", READ_WRITE | MADE)));
	GIVES(call(GETXATTR, (long)"/data/upper/share/package", (long)"trusted.overlay.opaque", (long)value, 8, 0, 0), 1);
	MUST(call(UMOUNT, (long)"/over", 0, 0, 0, 0, 0));
	make_folder("/data/added/share");
	make_folder("/data/added/share/package");
	close_file(MUST(open_file("/data/added/share/package/later", READ_WRITE | MADE)));
	MUST(call(MOUNT, (long)"overlay", (long)"/over", (long)"overlay", 0, (long)layers, 0));
	GIVES(open_file("/over/share/package/later", 0), -ENOENT);
	MUST(call(UMOUNT, (long)"/over", 0, 0, 0, 0, 0));
	MUST(call(REMOVEXATTR, (long)"/data/upper/share/package", (long)"trusted.overlay.opaque", 0, 0, 0, 0));
	MUST(call(MOUNT, (long)"overlay", (long)"/over", (long)"overlay", 0, (long)layers, 0));
	close_file(MUST(open_file("/over/share/package/later", 0)));
	close_file(MUST(open_file("/over/share/package/own", 0)));
	MUST(call(UMOUNT, (long)"/over", 0, 0, 0, 0, 0));
}

static void check_overlay(void)
{
	long file;
	char value[8];

	make_folder("/data/below");
	make_folder("/data/below/folder");
	close_file(MUST(open_file("/data/below/folder/inside", READ_WRITE | MADE)));
	close_file(MUST(open_file("/data/below/gone", READ_WRITE | MADE)));
	file = MUST(open_file("/data/below/moved", READ_WRITE | MADE));
	put(file, 0, 'm', 10);
	close_file(file);
	make_folder("/data/upper");
	make_folder("/data/work");
	file = MUST(open_file("/data/below/old", READ_WRITE | MADE));
	put(file, 0, 'o', 3 * PAGE + 1);
	close_file(file);
	MUST(call(MOUNT, (long)"overlay", (long)"/over", (long)"overlay", 0,
		  (long)"lowerdir=/data/below,upperdir=/data/upper,workdir=/data/work", 0));
	file = MUST(open_file("/over/old", READ_WRITE));
	put(file, PAGE, 'p', 1);
	CHECK(holds(file, 0, 'o', PAGE) && holds(file, PAGE, 'p', 1) && holds(file, PAGE + 1, 'o', 2 * PAGE));
	close_file(file);
	file = MUST(open_file("/over/new", READ_WRITE | MADE));
	put(file, 0, 'n', 10);
	close_file(file);
	MUST(call(SETXATTR, (long)"/over/new", (long)"user.word", (long)"yes", 3, 0, 0));
	MUST(call(RENAMEAT, AT_CWD, (long)"/over/new", AT_CWD, (long)"/over/old", 0, 0));
	GIVES(call(GETXATTR, (long)"/data/upper/old", (long)"user.word", (long)value, 8, 0, 0), 3);
	MUST(call(UNLINKAT, AT_CWD, (long)"/over/gone", 0, 0, 0, 0));
	is_covered("gone", "/over/gone", "/data/upper/gone");
	MUST(call(RENAMEAT, AT_CWD, (long)"/over/moved", AT_CWD, (long)"/over/there", 0, 0));
	is_covered("moved", "/over/moved", "/data/upper/moved");
	file = MUST(open_file("/over/there", 0));
	CHECK(about(file).size == 10 && holds(file, 0, 'm', 10));
	close_file(file);
	/* A folder in place of one from below does not show what that one has. */
	MUST(call(UNLINKAT, AT_CWD, (long)"/over/folder/inside", 0, 0, 0, 0));
	MUST(call(UNLINKAT, AT_CWD, (long)"/over/folder", 0x200, 0, 0, 0));	/* AT_REMOVEDIR */
	is_covered("folder", "/over/folder", "/data/upper/folder");
	make_folder("/over/folder");
	GIVES(open_file("/over/folder/inside", 0), -ENOENT);
	GIVES(call(GETXATTR, (long)"/data/upper/folder", (long)"trusted.overlay.opaque", (long)value, 8, 0, 0), 1);
	check_pipes("/over/through");
	MUST(call(UMOUNT, (long)"/over", 0, 0, 0, 0, 0));
	file = MUST(open_file("/data/upper/through", 0));
	CHECK(about(file).size == 150 && holds(file, 0, 's', 150));
	close_file(file);
	check_added_later();
	/* What is the file system's own is no program's. */
	GIVES(call(GETXATTR, (long)"/data/holes", (long)"trusted.dsx.room", (long)value, 8, 0, 0), -ENODATA);
}

/*
 * What the ext4 itself says of files that were written and closed, and that nobody synced: it is all that the
 * next mount has. The ext4 is looked at through its own mount.
 */
static long kept(const char *path)
{
	long file = MUST(open_file(path, 0)), size = about(file).size;

	close_file(file);
	return size;
}

static void write_word(const char *path, long flags, long length)
{
	long file = MUST(open_file(path, READ_WRITE | MADE | flags));

	memset(bytes, 'w', (word)length);
	GIVES(call(WRITE, file, (long)bytes, length, 0, 0, 0), length);
	close_file(file);
}

/*
 * The files of a distribution as it ends: an overlayfs over what is below and over plain files, whose ext4
 * nobody has mounted by itself any more. Somebody still has a folder there when it is all taken away.
 */
static void check_end(void)
{
	long folder, below;

	make_folder("/data/end");
	make_folder("/data/end-work");
	make_folder("/data/end-below");
	make_folder("/data/end-below/etc");
	write_word("/data/end-below/etc/there", 0, 1000);
	MUST(call(UMOUNT, (long)"/lower", DETACHED, 0, 0, 0, 0));
	MUST(call(MOUNT, (long)"overlay", (long)"/over", (long)"overlay", 0,
		  (long)"lowerdir=/data/end-below,upperdir=/data/end,workdir=/data/end-work", 0));
	/* A new file in a folder from below, one that is there below, and both through pipes. */
	write_word("/over/etc/new", EMPTIED, 150);
	write_word("/over/etc/there", EMPTIED, 160);
	put_through_pipes("/over/etc/piped", 170);
	write_word("/over/etc/again", EMPTIED, 5000);
	write_word("/over/etc/again", EMPTIED, 180);
	GIVES(kept("/over/etc/new"), 150);
	folder = MUST(open_file("/data", 0));
	below = MUST(open_file("/over/etc", 0));
	MUST(call(SYNCFS, folder, 0, 0, 0, 0, 0));
	MUST(call(UMOUNT, (long)"/over", DETACHED, 0, 0, 0, 0));
	MUST(call(UMOUNT, (long)"/data", DETACHED, 0, 0, 0, 0));
	/* The same ext4 is there still, for those who have the folders. */
	MUST(call(MOUNT, (long)"/dev/plain-data", (long)"/lower", (long)"ext4", 0, 0, 0));
	GIVES(kept("/lower/files/end/etc/new"), 150);
	GIVES(kept("/lower/files/end/etc/there"), 160);
	GIVES(kept("/lower/files/end/etc/piped"), 170);
	GIVES(kept("/lower/files/end/etc/again"), 180);
	close_file(below);
	close_file(folder);
	MUST(call(UMOUNT, (long)"/lower", 0, 0, 0, 0, 0));
	mount_it();
	GIVES(kept("/data/end/etc/new"), 150);
	GIVES(kept("/data/end/etc/piped"), 170);
}

/*
 * The kernel lets go of names that nobody uses when memory is short, and when nobody looks at the guest. What
 * was written to a file before is still the file's: ext4 has its length after a sync, with no name of it left.
 */
static void check_forgotten(void)
{
	long file, folder;

	MUST(call(MKDIRAT, AT_CWD, (long)"/names", 0755, 0, 0, 0));
	MUST(call(MOUNT, (long)"proc", (long)"/names", (long)"proc", 0, 0, 0));
	write_word("/data/forgotten", EMPTIED, 200);
	write_word("/data/forgotten-far", EMPTIED, 2 * PAGE + 5);
	file = MUST(open_file("/names/sys/vm/drop_caches", 1));
	GIVES(call(WRITE, file, (long)"2", 1, 0, 0, 0), 1);
	close_file(file);
	folder = MUST(open_file("/data", 0));
	GIVES(call(SYNCFS, folder, 0, 0, 0, 0, 0), 0);
	close_file(folder);
	GIVES(kept("/lower/files/forgotten"), 200);
	GIVES(kept("/lower/files/forgotten-far"), 2 * PAGE + 5);
	MUST(call(UMOUNT, (long)"/names", 0, 0, 0, 0, 0));
}

/* A file system that is made one to read alone has all that was written before on its disk. */
static void check_read_only(void)
{
	long file;

	write_word("/data/read-only", EMPTIED, 190);
	MUST(call(MOUNT, 0, (long)"/data", 0, REMOUNTED | READ_ONLY, 0, 0));
	GIVES(kept("/lower/files/read-only"), 190);
	unmount_it();
	mount_it();
	file = MUST(open_file("/data/read-only", 0));
	CHECK(about(file).size == 190 && holds(file, 0, 'w', 190));
	close_file(file);
}

static void name_number(char *path, long number)
{
	word at;

	for (at = 5; at--; number /= 10)
		path[at] = (char)('0' + number % 10);
}

/* More files than the ext4 has places for. */
static void check_growth(void)
{
	static char path[] = "/data/many/00000";
	long before = space_of("/lower").files, number;

	make_folder("/data/many");
	CHECK(before < FILES);
	for (number = 0; number < FILES; number++) {
		name_number(path + 11, number);
		close_file(MUST(open_file(path, READ_WRITE | MADE)));
	}
	CHECK(space_of("/lower").files > before);
	say_number("plain: the ext4 had places for ", before);
	say_number(" files and has for ", space_of("/lower").files);
	say("\n");
}

static void check_again(void)
{
	long file = MUST(open_file("/data/one", READ_WRITE));

	GIVES(about(file).size, 3 * PAGE);
	CHECK(holds(file, 0, 'e', 1) && holds(file, 1, 'a', PAGE - 1) && holds(file, PAGE + 10, 0, 2 * PAGE - 10));
	close_file(file);
	file = MUST(open_file("/data/holes", READ_WRITE));
	GIVES(about(file).size, 64 * MIB);
	CHECK(about(file).blocks <= 16 * PIECE / 512);
	CHECK(holds(file, 4 * MIB + 10, 'j', 10) && holds(file, 6 * MIB + PAGE, 'k', 1) &&
	      holds(file, 2 * MIB, 'l', 1) && holds(file, 8 * MIB, 'i', PAGE));
	close_file(file);
	file = MUST(open_file("/data/upper/old", READ_WRITE));
	CHECK(about(file).size == 10 && holds(file, 0, 'n', 10));
	close_file(file);
	close_file(MUST(open_file("/data/many/19999", READ_WRITE)));
}

/* How many pages the limit still leaves. */
static long left(void)
{
	return space_of("/data").free;
}

/* Mounted with 8 MiB, of which 2 are said to be used. */
static void check_limit(void)
{
	long first, second, sparse, before, at;
	int i;

	GIVES(space_of("/data").blocks, 8 * MIB / PAGE);
	GIVES(left(), 6 * MIB / PAGE);
	first = MUST(open_file("/data/first", READ_WRITE | MADE));
	for (at = 0; at < 4 * MIB; at += 2 * PIECE)
		put(first, at, 'r', 2 * PIECE);
	GIVES(left(), 2 * MIB / PAGE);
	second = MUST(open_file("/data/second", READ_WRITE | MADE));
	GIVES(call(FALLOCATE, second, 0, 0, 3 * MIB, 0, 0), -ENOSPC);
	GIVES(about(second).size, 0);
	GIVES(left(), 2 * MIB / PAGE);
	MUST(call(FALLOCATE, second, 0, 0, 2 * MIB, 0, 0));
	GIVES(left(), 0);
	GIVES(call(PWRITE, second, (long)bytes, 1, 2 * MIB, 0, 0), -ENOSPC);
	/* What has its room is written still, and every byte that is given back is there at once. */
	put(second, MIB, 's', PAGE);
	MUST(call(FTRUNCATE, first, MIB + 1, 0, 0, 0, 0));
	GIVES(left(), 3 * MIB / PAGE - 1);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/first", 0, 0, 0, 0));
	GIVES(left(), 3 * MIB / PAGE - 1);
	close_file(first);
	GIVES(left(), 4 * MIB / PAGE);
	/*
	 * A cut just before that has a work item hold what is left of the file, once the host's disk has the cut.
	 * That is a while later, so the file goes after another time in each turn: with its name first, or with
	 * whoever has it open.
	 */
	for (i = 0; i < 1000; i++) {
		long time[2] = { 0, i * 10000L };

		first = MUST(open_file("/data/first", READ_WRITE | MADE));
		put(first, 0, 'r', 2 * PIECE);
		MUST(call(FTRUNCATE, first, PAGE + 1, 0, 0, 0, 0));
		MUST(call(NANOSLEEP, (long)time, 0, 0, 0, 0, 0));
		if (i & 1)
			close_file(first);
		MUST(call(UNLINKAT, AT_CWD, (long)"/data/first", 0, 0, 0, 0));
		if (!(i & 1))
			close_file(first);
		GIVES(left(), 4 * MIB / PAGE);
	}
	/* A hole does not count, and what is written into one does. */
	sparse = MUST(open_file("/data/sparse", READ_WRITE | MADE));
	MUST(call(FTRUNCATE, sparse, 1024 * MIB, 0, 0, 0, 0));
	GIVES(left(), 4 * MIB / PAGE);
	put(sparse, 512 * MIB, 't', PIECE);
	put(sparse, 512 * MIB + 5, 't', 1);
	GIVES(left(), (4 * MIB - PIECE) / PAGE);
	for (at = 0; at < PIECE; at += PAGE)
		MUST(call(FALLOCATE, sparse, PUNCH_HOLE, 512 * MIB + at, PAGE, 0, 0));
	GIVES(left(), 4 * MIB / PAGE);
	GIVES(call(FALLOCATE, sparse, KEEP_SIZE, 0, 5 * MIB, 0, 0), -ENOSPC);
	put(sparse, 700 * MIB, 'u', PAGE);
	close_file(sparse);
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/sparse", 0, 0, 0, 0));
	GIVES(left(), 4 * MIB / PAGE);
	/* One with holes that was there before: what it has room for is said by the host. */
	before = left();
	MUST(call(UNLINKAT, AT_CWD, (long)"/data/holes", 0, 0, 0, 0));
	CHECK(left() > before && left() <= before + 16 * PIECE / PAGE);
	close_file(second);
}

void begin(void);
void begin(void)
{
	long file;

	make_folder("/lower");
	make_folder("/data");
	make_folder("/over");
	MUST(call(MKNODAT, AT_CWD, (long)"/dev/plain-data", DISK, DATA_DISK, 0, 0));
	mount_it();
	check_one_copy();
	check_large();
	check_lent();
	check_in_order();
	is_loaded();
	threads_write();
	starts_again();
	check_times();
	check_holes();
	check_room();
	check_space();
	check_handles();
	check_verity();
	MUST(call(MKNODAT, AT_CWD, (long)"/null", 0020666, 0x103, 0, 0));
	check_pipes("/data/through");
	check_overlay();
	check_end();
	check_forgotten();
	check_read_only();
	check_growth();
	/* For plain.sh, which looks for it among the host's files. */
	file = MUST(open_file("/data/word", READ_WRITE | MADE));
	GIVES(call(WRITE, file, (long)"what a plain file holds is the host's to read\n", 46, 0, 0, 0), 46);
	close_file(file);
	unmount_it();
	mount_it();
	file = MUST(open_file("/data/upper/through", 0));
	CHECK(about(file).size == 150 && holds(file, 0, 's', 150));
	close_file(file);
	check_again();
	unmount_it();
	mount_with("contents=shared/plain,plain,limit=8388608,used=2097152");
	check_limit();
	unmount_it();
	say("plain: files of the host held what plain files do\n");
	call(REBOOT, (long)0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
	GIVES(0, 1);
}

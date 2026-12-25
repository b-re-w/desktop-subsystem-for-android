// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * An ext4 that nobody can write has no thread of its own (arch/hosted/fs/queue.c), and one that can be
 * written has it as ever.
 *
 * It is the first program of a kernel of its own (rdinit=/mounts). It mounts an ext4 of the test program's
 * disk (disk.sh) on several read-only loop devices, as Android mounts its APEXes, and the ext4 of the
 * guest's data to be written, and counts the threads that wait for ext4's writes. A mount that is gone
 * and made anew has none either, a file of it reads as it should, and the kernel refuses to have it
 * written.
 *
 * It uses no library (cost.c says how it is built). It powers off when all is as it should be, and ends
 * with status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;
typedef unsigned int half;

#define AT_CWD (-100)
#define READ_WRITE 2
#define EACCES 13
#define DISK 0060600
#define DEVICE 0020600
#define SYSTEM_DISK 0x10300	/* 259:0 */
#define DATA_DISK 0x10302	/* 259:2 */
#define LOOPS 6
#define LOOP(number) (0x700 + (number))	/* 7:0 */
#define LOOP_CONTROL 0xaed	/* 10:237 */
#define LOOP_CONFIGURE 0x4c0a
#define LOOP_ADD 0x4c80
#define READ_ONLY 1
#define REMOUNT 32
#define PROCESSES 2000

#if defined(__x86_64__)

enum { READ = 0, WRITE = 1, CLOSE = 3, IOCTL = 16, MOUNT = 165, UMOUNT = 166, REBOOT = 169,
       EXIT_ALL = 231, OPENAT = 257, MKDIRAT = 258, MKNODAT = 259 };

static long call(long number, long a, long b, long c, long d, long e)
{
	register long r10 __asm__("r10") = d;
	register long r8 __asm__("r8") = e;
	long result;

	__asm__ volatile("syscall" : "=a" (result)
			 : "a" (number), "D" (a), "S" (b), "d" (c), "r" (r10), "r" (r8)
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

enum { IOCTL = 29, MKNODAT = 33, MKDIRAT = 34, UMOUNT = 39, MOUNT = 40, OPENAT = 56, CLOSE = 57,
       READ = 63, WRITE = 64, EXIT_ALL = 94, REBOOT = 142 };

static long call(long number, long a, long b, long c, long d, long e)
{
	register long x8 __asm__("x8") = number;
	register long x0 __asm__("x0") = a;
	register long x1 __asm__("x1") = b;
	register long x2 __asm__("x2") = c;
	register long x3 __asm__("x3") = d;
	register long x4 __asm__("x4") = e;

	__asm__ volatile("svc #0" : "+r" (x0)
			 : "r" (x8), "r" (x1), "r" (x2), "r" (x3), "r" (x4) : "memory");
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

/* The compiler may make calls of these for loops and copies, library or not. */
void *memset(void *to, int value, word length);
void *memset(void *to, int value, word length)
{
	volatile char *at = to;

	while (length--)
		*at++ = (char)value;
	return to;
}

static void say(const char *text)
{
	word length = 0;

	while (text[length])
		length++;
	call(WRITE, 1, (long)text, (long)length, 0, 0);
}

static void say_number(const char *before, word number, const char *after)
{
	char digits[24];
	word at = sizeof(digits);

	digits[--at] = 0;
	do
		digits[--at] = (char)('0' + number % 10);
	while (number /= 10);
	say(before);
	say(digits + at);
	say(after);
}

static long must(long result, const char *what)
{
	if (result >= 0)
		return result;
	say("mounts: failed: ");
	say(what);
	say_number(", error ", (word)-result, "\n");
	for (;;)
		call(EXIT_ALL, 1, 0, 0, 0, 0);
}

static long open_file(const char *path, long flags)
{
	return call(OPENAT, AT_CWD, (long)path, flags, 0, 0);
}

/* "/loop0" and so on, in the memory of the caller. */
static const char *numbered(char *path, const char *name, word number)
{
	word at = 0;

	while (name[at])
		path[at] = name[at], at++;
	path[at++] = (char)('0' + number);
	path[at] = 0;
	return path;
}

/* struct loop_config */
static struct {
	half file, block_size;
	word device, inode, node, offset, limit;
	half number, encryption, key_size, flags;
	char names[128], key[32];
	word init[2], reserved[8];
} config;

static void mount_loop(word number)
{
	char device[24], folder[24];

	must(call(MOUNT, (long)numbered(device, "/dev/mounts-loop", number),
		  (long)numbered(folder, "/loop", number), (long)"ext4", READ_ONLY, 0),
	     "an ext4 of the disk");
}

static int begins(const char *text, const char *with)
{
	while (*with)
		if (*text++ != *with++)
			return 0;
	return 1;
}

/* How many threads wait for the writes of an ext4. */
static word count_threads(void)
{
	word process, found = 0;

	for (process = 1; process < PROCESSES; process++) {
		char path[32], name[64];
		word number = process, to = 0;
		const char *before = "/proc/";
		const char *after = "/comm";
		char digits[8];
		word count = 0;
		long file, length;

		do
			digits[count++] = (char)('0' + number % 10);
		while (number /= 10);
		while (*before)
			path[to++] = *before++;
		while (count)
			path[to++] = digits[--count];
		while (*after)
			path[to++] = *after++;
		path[to] = 0;
		file = open_file(path, 0);
		if (file < 0)
			continue;
		length = call(READ, file, (long)name, sizeof(name) - 1, 0, 0);
		call(CLOSE, file, 0, 0, 0, 0);
		if (length <= 0)
			continue;
		name[length] = 0;
		found += begins(name, "kworker/R-ext4-rsv");
	}
	return found;
}

static void expect(word threads, const char *when)
{
	word found = count_threads();

	if (found == threads)
		return;
	say("mounts: ");
	say(when);
	say_number(", ", found, " threads wait for the writes of an ext4\n");
	must(-1, "the threads");
}

void begin(void);
void begin(void)
{
	char path[32], line[8];
	long control, payload, file;
	word number;

	must(call(MKDIRAT, AT_CWD, (long)"/disk", 0700, 0, 0), "a folder");
	must(call(MKDIRAT, AT_CWD, (long)"/written", 0700, 0, 0), "a folder");
	must(call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0), "/proc");
	must(call(MKNODAT, AT_CWD, (long)"/dev/mounts-disk", DISK, SYSTEM_DISK, 0), "a node");
	must(call(MKNODAT, AT_CWD, (long)"/dev/mounts-data", DISK, DATA_DISK, 0), "a node");
	must(call(MOUNT, (long)"/dev/mounts-disk", (long)"/disk", (long)"erofs", READ_ONLY, 0),
	     "the disk");
	expect(0, "before any ext4 is mounted");

	must(call(MKNODAT, AT_CWD, (long)"/dev/mounts-control", DEVICE, LOOP_CONTROL, 0), "a node");
	control = must(open_file("/dev/mounts-control", READ_WRITE), "what makes loop devices");
	/* Opened to be read alone, as Android's apexd does it, which makes the device read-only. */
	payload = must(open_file("/disk/payload.img", 0), "the file with an ext4");
	for (number = 0; number < LOOPS; number++) {
		numbered(path, "/dev/mounts-loop", number);
		must(call(IOCTL, control, LOOP_ADD, (long)number, 0, 0), "a loop device to make");
		must(call(MKNODAT, AT_CWD, (long)path, DISK, (long)LOOP(number), 0), "a node");
		file = must(open_file(path, 0), "a loop device");
		config.file = (half)payload;
		config.offset = 4096;
		must(call(IOCTL, file, LOOP_CONFIGURE, (long)&config, 0, 0), "a loop device's file");
		call(CLOSE, file, 0, 0, 0, 0);
		must(call(MKDIRAT, AT_CWD, (long)numbered(path, "/loop", number), 0700, 0, 0),
		     "a folder");
		mount_loop(number);
	}
	expect(0, "with six that nobody can write");

	must(call(MOUNT, (long)"/dev/mounts-data", (long)"/written", (long)"ext4", 0, 0),
	     "the ext4 of the data");
	expect(1, "with one more, to be written");

	must(call(UMOUNT, (long)"/loop0", 0, 0, 0, 0), "an ext4 of the disk, to unmount");
	mount_loop(0);
	expect(1, "with one mounted anew");
	if (call(MOUNT, 0, (long)"/loop0", 0, REMOUNT, 0) != -EACCES)
		must(-1, "a read-only device was mounted to be written");
	file = must(open_file("/loop0/numbers.txt", 0), "a file of the ext4");
	must(call(READ, file, (long)line, sizeof(line), 0, 0) == sizeof(line) ? 0 : -1, "the file");
	must(begins(line, "0000000\n") ? 0 : -1, "what the file holds");
	call(CLOSE, file, 0, 0, 0, 0);

	must(call(UMOUNT, (long)"/written", 0, 0, 0, 0), "the ext4 of the data, to unmount");
	expect(0, "once the one that was written is gone");
	say("mounts: an ext4 that nobody can write has no thread of its own\n");
	/* LINUX_REBOOT_CMD_POWER_OFF */
	must(call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0), "powering off");
	must(-1, "the kernel went on");
}

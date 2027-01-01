// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A serial port of the host's as a program of the guest has it (arch/hosted/kernel/serial.c).
 *
 * It is the first program of a kernel of its own (rdinit=/serial), whose host plays two ports
 * (dsx/hal/serial_played.rs). .github/scripts/kernel/serial.sh runs it.
 *
 * - The terminals come, with the adapter's numbers above them in sysfs.
 * - Bytes go to the port and come back in order, more than are on their way at once.
 * - The rate and the rest of the line, DTR and RTS are the port's as they were set.
 * - The port is open while the terminal is, for two openings of it once, and not a moment longer.
 * - One that another program has is busy.
 * - An adapter that is taken out ends a read that waits, and its terminal goes.
 *
 * It uses no library (cost.c says how it is built). It powers off when all is as it should be, and ends with
 * status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;
typedef unsigned int half;

#define HERE -100		/* AT_FDCWD */
#define READ_WRITE 2
#define NOT_MINE 0400		/* O_NOCTTY */
#define EIO 5
#define ENXIO 6
#define EBUSY 16
#define ENODEV 19
#define TCGETS 0x5401
#define TCSETS 0x5402
#define TIOCMGET 0x5415
#define TIOCMBIS 0x5416
#define TIOCMBIC 0x5417
#define TIOCM_DTR 0x002
#define TIOCM_RTS 0x004
#define TIOCM_CTS 0x020
#define TIOCM_DSR 0x100
#define B115200 0010002
#define CSIZE 0000060
#define CS7 0000040
#define CS8 0000060
#define CSTOPB 0000100
#define CREAD 0000200
#define PARENB 0000400
#define CLOCAL 0004000
#define CRTSCTS 020000000000u
#define CHARACTERS 0020000	/* S_IFCHR */
#define USB 188
#define MUCH 20000
/* More than is on its way to a port at once, and the end of a line. */
#define PIECE (97 * 60)
#define LOOKS 1000

/* The line of a terminal as TCGETS has it. VTIME and VMIN are the 6th and the 7th of `chars`. */
struct line {
	half input, output, control, local;
	unsigned char discipline, chars[19];
};

#if defined(__x86_64__)

enum { READ = 0, WRITE = 1, CLOSE = 3, IOCTL = 16, NANOSLEEP = 35, EXIT_ALL = 231, MOUNT = 165, REBOOT = 169, OPENAT = 257,
       MKDIRAT = 258, MKNODAT = 259 };

static long call(long number, long a, long b, long c, long d, long e)
{
	register long r10 __asm__("r10") = d;
	register long r8 __asm__("r8") = e;
	long result;

	__asm__ volatile("syscall" : "=a" (result) : "a" (number), "D" (a), "S" (b), "d" (c), "r" (r10), "r" (r8)
			 : "rcx", "r11", "memory");
	return result;
}

__asm__("	.text\n	.globl _start\n_start:	xorl %ebp, %ebp\n	andq $-16, %rsp\n	call begin\n	ud2\n");

#elif defined(__aarch64__)

enum { MKNODAT = 33, MKDIRAT = 34, IOCTL = 29, MOUNT = 40, OPENAT = 56, CLOSE = 57, READ = 63, WRITE = 64, EXIT_ALL = 94, NANOSLEEP = 101,
       REBOOT = 142 };

static long call(long number, long a, long b, long c, long d, long e)
{
	register long x8 __asm__("x8") = number;
	register long x0 __asm__("x0") = a;
	register long x1 __asm__("x1") = b;
	register long x2 __asm__("x2") = c;
	register long x3 __asm__("x3") = d;
	register long x4 __asm__("x4") = e;

	__asm__ volatile("svc #0" : "+r" (x0) : "r" (x8), "r" (x1), "r" (x2), "r" (x3), "r" (x4) : "memory");
	return x0;
}

__asm__("	.text\n	.globl _start\n_start:	mov x29, #0\n	bl begin\n	brk #1\n");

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
	call(WRITE, 1, (long)text, (long)length_of(text), 0, 0);
}

static void fail(const char *what, const char *more)
{
	say("serial: failed: ");
	say(what);
	say(more);
	say("\n");
	for (;;)
		call(EXIT_ALL, 1, 0, 0, 0, 0);
}

static int same(const char *one, const char *other)
{
	while (*one && *one == *other) {
		one++;
		other++;
	}
	return *one == *other;
}

static long opens(const char *path)
{
	return call(OPENAT, HERE, (long)path, READ_WRITE | NOT_MINE, 0, 0);
}

/* Whether an opening says that no such terminal is there. */
static int is_none(long port)
{
	return port == -ENXIO || port == -ENODEV;
}

static void rest(void)
{
	long time[2] = { 0, 10000000 };

	call(NANOSLEEP, (long)time, 0, 0, 0, 0);
}

static void writes(long port, const char *bytes, word length)
{
	word done = 0;
	long now;

	while (done < length) {
		now = call(WRITE, port, (long)bytes + (long)done, (long)(length - done), 0, 0);
		if (now <= 0)
			fail("a write", "");
		done += (word)now;
	}
}

static void reads(long port, char *bytes, word length)
{
	word done = 0;
	long now;

	while (done < length) {
		now = call(READ, port, (long)bytes + (long)done, (long)(length - done), 0, 0);
		if (now <= 0)
			fail("a read", "");
		done += (word)now;
	}
}

/* Tells the port `line`, and has it answer `answer`. */
static void asks(long port, const char *line, const char *answer)
{
	static char said[256];
	word at = 0;

	writes(port, line, length_of(line));
	writes(port, "\n", 1);
	do {
		if (at == sizeof(said))
			fail("the answer has no end: ", line);
		reads(port, said + at, 1);
	} while (said[at++] != '\n');
	said[at - 1] = 0;
	if (!same(said, answer)) {
		say("serial: it says ");
		say(said);
		say(" and not ");
		say(answer);
		say("\n");
		fail("what the port was told: ", line);
	}
}

static void sets(long port, half control)
{
	struct line line;

	if (call(IOCTL, port, TCGETS, (long)&line, 0, 0))
		fail("the line", "");
	line.input = 0;
	line.output = 0;
	line.local = 0;
	line.control = control | CREAD | CLOCAL;
	line.chars[5] = 0;
	line.chars[6] = 1;
	if (call(IOCTL, port, TCSETS, (long)&line, 0, 0))
		fail("setting the line", "");
}

static void has(const char *path, const char *text)
{
	static char read[64];
	long file = call(OPENAT, HERE, (long)path, 0, 0, 0), length;

	if (file < 0)
		fail("there is no ", path);
	length = call(READ, file, (long)read, sizeof(read) - 1, 0, 0);
	read[length > 0 ? length : 0] = 0;
	if (!same(read, text))
		fail("another text in ", path);
	call(CLOSE, file, 0, 0, 0, 0);
}

static void much(long port)
{
	static char sent[MUCH], came[MUCH];
	word at, piece;

	/* Lines of several lengths, each another. They come back while more go. */
	for (at = 0; at < MUCH; at++)
		sent[at] = (char)(at % 97 == 96 || at == MUCH - 1 ? '\n' : 'a' + (at * 7 + at / 97) % 26);
	for (at = 0; at < MUCH; at += piece) {
		piece = MUCH - at < PIECE ? MUCH - at : PIECE;
		writes(port, sent + at, piece);
		reads(port, came + at, piece);
	}
	for (at = 0; at < MUCH; at++)
		if (sent[at] != came[at])
			fail("the bytes that came back are others", "");
}

static void ports(void)
{
	long port, other, lines;
	int looks;

	/* They come once the host's program answered, which the start does not wait for. */
	for (looks = 0; is_none(port = opens("/dev/ttyUSB0")); looks++) {
		if (looks == LOOKS)
			fail("no port came", "");
		rest();
	}
	if (port < 0)
		fail("the port does not open", "");
	has("/sys/class/tty/ttyUSB0/device/../../idVendor", "1209\n");
	has("/sys/class/tty/ttyUSB0/device/../../idProduct", "0001\n");
	has("/sys/class/tty/ttyUSB0/device/../../serial", "FIRST\n");
	has("/sys/class/tty/ttyUSB0/device/../interface", "Played port (FIRST)\n");
	sets(port, B115200 | CS8);
	say("serial: the terminal is there, below its adapter\n");

	asks(port, "hello", "hello");
	much(port);
	say("serial: bytes go and come back in order\n");

	asks(port, "set", "115200 8 0 0 0 3");
	sets(port, B115200 | CS7 | CSTOPB | PARENB | CRTSCTS);
	asks(port, "set", "115200 7 1 2 1 3");
	sets(port, B115200 | CS8);
	lines = TIOCM_DTR;
	if (call(IOCTL, port, TIOCMBIC, (long)&lines, 0, 0))
		fail("DTR", "");
	asks(port, "set", "115200 8 0 0 0 2");
	if (call(IOCTL, port, TIOCMBIS, (long)&lines, 0, 0))
		fail("DTR", "");
	lines = 0;
	if (call(IOCTL, port, TIOCMGET, (long)&lines, 0, 0))
		fail("the lines", "");
	if ((half)lines != (TIOCM_DTR | TIOCM_RTS | TIOCM_CTS | TIOCM_DSR))
		fail("other lines are held", "");
	say("serial: the line is as it was set\n");

	/* The same port for both, until the last one closes it. */
	other = opens("/dev/ttyUSB0");
	if (other < 0)
		fail("the terminal does not open twice", "");
	asks(other, "opens", "1");
	call(CLOSE, other, 0, 0, 0, 0);
	asks(port, "opens", "1");
	call(CLOSE, port, 0, 0, 0, 0);
	port = opens("/dev/ttyUSB0");
	if (port < 0)
		fail("the port was not let go of", "");
	sets(port, B115200 | CS8);
	asks(port, "opens", "2");
	other = opens("/dev/ttyUSB1");
	if (other != -EBUSY)
		fail("a port of another program's is not busy", "");
	say("serial: the port is open only while the terminal is\n");

	writes(port, "leave\n", 6);
	{
		char byte;
		long now = call(READ, port, (long)&byte, 1, 0, 0);

		if (now != 0 && now != -EIO)
			fail("a read goes on without the adapter", "");
	}
	call(CLOSE, port, 0, 0, 0, 0);
	for (looks = 0; !is_none(port = opens("/dev/ttyUSB0")); looks++) {
		if (port >= 0)
			fail("the port opens without its adapter", "");
		if (looks == LOOKS)
			fail("the terminal stays without its adapter", "");
		rest();
	}
	if (opens("/dev/ttyUSB1") != -EBUSY)
		fail("the other adapter is gone too", "");
	say("serial: an adapter that is taken out takes its terminal along\n");
}

void begin(void);
void begin(void)
{
	call(MKDIRAT, HERE, (long)"/dev", 0755, 0, 0);
	call(MKDIRAT, HERE, (long)"/sys", 0755, 0, 0);
	if (call(MOUNT, (long)"sysfs", (long)"/sys", (long)"sysfs", 0, 0))
		fail("sysfs", "");
	/* The numbers that Linux has for these. Who makes the nodes is another matter in each guest. */
	if (call(MKNODAT, HERE, (long)"/dev/ttyUSB0", CHARACTERS | 0600, USB << 8, 0) ||
	    call(MKNODAT, HERE, (long)"/dev/ttyUSB1", CHARACTERS | 0600, USB << 8 | 1, 0))
		fail("the nodes", "");
	ports();
	say("serial: the port was used as a program of the host uses it\n");
	call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0);
	fail("the end", "");
}

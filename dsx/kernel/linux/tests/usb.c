// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A device on USB of the host's as a program of the guest has it (arch/hosted/kernel/usb.c).
 *
 * It is the first program of a kernel of its own (rdinit=/usb), whose host plays two devices
 * (dsx/hal/usb_played.rs says what each endpoint does). .github/scripts/kernel/usb.sh runs it.
 *
 * - The files come, with the same descriptors that sysfs has, its numbers and its texts.
 * - The host opens the device at the first transfer and not before, and lets go of it when the file closes.
 * - Bytes go by bulk, interrupt, isochronous and control transfers, several on their way at once.
 * - A transfer is taken back, and one ends when its time is over.
 * - What another program of the host has is busy when it is claimed, and opens all the same.
 * - A device that is taken out ends what is on its way, and its file goes.
 *
 * It uses no library (cost.c says how it is built). It powers off when all is as it should be, and ends with
 * status 1 otherwise, at which the kernel panics.
 */

typedef unsigned long word;
typedef unsigned int half;
typedef unsigned char byte;

#define HERE -100		/* AT_FDCWD */
#define READ_WRITE 2
#define ENOENT 2
#define ENXIO 6
#define EAGAIN 11
#define EBUSY 16
#define ENODEV 19
#define EPIPE 32
#define ENODATA 61
#define ESHUTDOWN 108
#define ETIMEDOUT 110
#define CHARACTERS 0020000	/* S_IFCHR */
#define USB 189
#define LOOKS 1000
#define MUCH 100000
#define DESCRIPTORS 89

/* include/uapi/linux/usbdevice_fs.h */
struct control {
	byte kind, request;
	unsigned short value, index, length;
	half timeout;
	void *data;
};

struct bulk {
	half endpoint, length, timeout;
	void *data;
};

struct packet {
	half length, actual, status;
};

struct urb {
	byte type, endpoint;
	int status;
	half flags;
	void *buffer;
	int length, actual, start, packets, errors;
	half signal;
	void *context;
	struct packet each[3];
};

struct setting {
	half interface, setting;
};

#define ASK(way, number, size) ((half)(way) << 30 | (half)(size) << 16 | 'U' << 8 | (number))
#define CONTROL ASK(3, 0, sizeof(struct control))
#define BULK ASK(3, 2, sizeof(struct bulk))
#define SETTING ASK(2, 4, sizeof(struct setting))
#define SUBMIT ASK(2, 10, 56)
#define DISCARD ASK(0, 11, 0)
#define REAP ASK(1, 12, 8)
#define REAP_NOW ASK(1, 13, 8)
#define CLAIM ASK(2, 15, 4)
#define RELEASE ASK(2, 16, 4)
#define CLEAR ASK(2, 21, 4)
#define ABILITIES ASK(2, 26, 4)
#define SPEED ASK(0, 31, 0)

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
	say("usb: failed: ");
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
	return call(OPENAT, HERE, (long)path, READ_WRITE, 0, 0);
}

/* Whether an opening says that no such device is there. */
static int is_none(long file)
{
	return file == -ENXIO || file == -ENODEV;
}

static void rest(void)
{
	long time[2] = { 0, 10000000 };

	call(NANOSLEEP, (long)time, 0, 0, 0, 0);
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

static long asks(long file, half what, void *with)
{
	return call(IOCTL, file, what, (long)with, 0, 0);
}

static void wants(long found, long wanted, const char *what)
{
	if (found != wanted)
		fail(what, "");
}

static long control(long file, byte kind, byte request, half value, half index, void *data, half length)
{
	struct control it = { kind, request, (unsigned short)value, (unsigned short)index,
			      (unsigned short)length, 1000, data };

	return asks(file, CONTROL, &it);
}

static long bulk(long file, half endpoint, void *data, half length, half timeout)
{
	struct bulk it = { endpoint, length, timeout, data };

	return asks(file, BULK, &it);
}

/* How often the host opened the device, and which of its interfaces are claimed. */
static void counts(long file, byte opens, byte first, byte second, const char *what)
{
	byte says[3] = { 0, 0, 0 };

	wants(control(file, 0xc0, 1, 0, 0, says, 3), 3, "the counts");
	if (says[0] != opens || says[1] != first || says[2] != second)
		fail("the counts are others: ", what);
}

static struct urb *reaped(long file)
{
	struct urb *it = 0;

	wants(asks(file, REAP, &it), 0, "reaping");
	return it;
}

static void described(long file)
{
	static byte own[512], shown[512], text[64];
	static const byte serial[] = { 12, 3, 'F', 0, 'I', 0, 'R', 0, 'S', 0, 'T', 0 };
	long other = call(OPENAT, HERE, (long)"/sys/bus/usb/devices/1-2/descriptors", 0, 0, 0), at;

	wants(call(READ, file, (long)own, sizeof(own), 0, 0), DESCRIPTORS, "the length of the descriptors");
	wants(call(READ, other, (long)shown, sizeof(shown), 0, 0), DESCRIPTORS, "the length in sysfs");
	call(CLOSE, other, 0, 0, 0, 0);
	for (at = 0; at < DESCRIPTORS; at++)
		if (own[at] != shown[at])
			fail("sysfs has other descriptors", "");
	if (own[0] != 18 || own[8] != 0x09 || own[9] != 0x12)
		fail("they are another device's", "");
	has("/sys/bus/usb/devices/1-2/idVendor", "1209\n");
	has("/sys/bus/usb/devices/1-2/busnum", "1\n");
	has("/sys/bus/usb/devices/1-2/devnum", "2\n");
	has("/sys/bus/usb/devices/1-2/speed", "480\n");
	has("/sys/bus/usb/devices/1-2/bConfigurationValue", "1\n");
	has("/sys/bus/usb/devices/1-2/manufacturer", "DSX\n");
	has("/sys/bus/usb/devices/1-2/product", "Played device\n");
	has("/sys/bus/usb/devices/1-2/1-2:1.1/bInterfaceNumber", "01\n");
	/* A device that is asked for one of its texts answers in the host's stead. */
	wants(control(file, 0x80, 6, 3 << 8 | 3, 0x409, text, sizeof(text)), sizeof(serial), "a text");
	for (at = 0; at < (long)sizeof(serial); at++)
		if (text[at] != serial[at])
			fail("another text", "");
	wants(asks(file, SPEED, 0), 3, "the speed");
}

static void transfers(long file)
{
	static byte sent[MUCH], came[MUCH];
	static struct urb reads[4], packets[2];
	struct setting setting = { 1, 1 };
	half interface = 0, endpoint;
	struct urb *it = 0;
	long at, done;

	wants(asks(file, CLAIM, &interface), 0, "claiming");
	wants(asks(file, CLAIM, &interface), 0, "claiming again");
	for (at = 0; at < MUCH; at++)
		sent[at] = (byte)(at * 7 + at / 251);
	wants(bulk(file, 1, sent, MUCH, 0), MUCH, "a bulk write");
	wants(bulk(file, 0x81, came, MUCH, 0), MUCH, "a bulk read");
	for (at = 0; at < MUCH; at++)
		if (sent[at] != came[at])
			fail("the bytes that came back are others", "");
	wants(bulk(file, 0x82, came, 8, 0), 1, "an interrupt transfer");
	wants(came[0], 1, "what it brought");

	/* Four reads on their way at once, which end in their order. */
	for (at = 0; at < 4; at++) {
		reads[at].type = 3;
		reads[at].endpoint = 0x81;
		reads[at].buffer = came + at * 10;
		reads[at].length = 10;
		reads[at].context = &reads[at];
		wants(asks(file, SUBMIT, &reads[at]), 0, "submitting");
	}
	wants(asks(file, REAP_NOW, &it), -EAGAIN, "reaping what is not done");
	wants(bulk(file, 1, sent, 35, 0), 35, "a write for them");
	for (done = 0; done < 4; done++) {
		it = reaped(file);
		at = it - reads;
		if (at < 0 || at > 3 || it->status || it->actual != (at == 3 ? 5 : 10) || it->context != it)
			fail("a read ended otherwise", "");
	}
	for (at = 0; at < 35; at++)
		if (came[at] != sent[at])
			fail("the reads have each other's bytes", "");
	say("usb: bytes go and come back in order\n");

	/* Taken back, over its time, and standing still. */
	wants(asks(file, SUBMIT, &reads[0]), 0, "submitting again");
	wants(asks(file, DISCARD, &reads[0]), 0, "discarding");
	wants(reaped(file)->status, -ENOENT, "what was discarded");
	wants(asks(file, DISCARD, &reads[0]), -22, "discarding what is over");
	wants(bulk(file, 0x81, came, 8, 50), -ETIMEDOUT, "a read over its time");
	wants(control(file, 0x40, 3, 0, 0, 0, 0), 0, "a request");
	wants(bulk(file, 0x81, came, 8, 0), -EPIPE, "an endpoint that stands still");
	endpoint = 0x81;
	wants(asks(file, CLEAR, &endpoint), 0, "clearing it");
	wants(bulk(file, 1, sent, 4, 0), 4, "a write behind that");
	wants(bulk(file, 0x81, came, 8, 0), 4, "a read behind that");
	wants(control(file, 0xc0, 99, 0, 0, came, 4), -EPIPE, "a request that the device has not");
	say("usb: a transfer ends as it should\n");

	interface = 1;
	wants(asks(file, CLAIM, &interface), 0, "claiming the other");
	wants(asks(file, SETTING, &setting), 0, "its setting");
	for (at = 0; at < 2; at++) {
		packets[at].type = 0;
		packets[at].flags = 2;
		packets[at].endpoint = at ? 0x83 : 0x03;
		packets[at].buffer = at ? came : sent;
		packets[at].length = at ? 30 : 15;
		packets[at].packets = 3;
		for (done = 0; done < 3; done++)
			packets[at].each[done].length = at ? 10 : (half)(4 + done);
		wants(asks(file, SUBMIT, &packets[at]), 0, "submitting packets");
		if (reaped(file) != &packets[at] || packets[at].status || packets[at].errors ||
		    packets[at].actual != 15)
			fail("packets ended otherwise", "");
		for (done = 0; done < 3; done++)
			if (packets[at].each[done].actual != (half)(4 + done) || packets[at].each[done].status)
				fail("a packet is another", "");
	}
	/* Each in its own place. */
	if (came[0] != sent[0] || came[10] != sent[4] || came[20] != sent[9])
		fail("the packets' bytes are others", "");
	wants(asks(file, RELEASE, &interface), 0, "releasing");
	wants(asks(file, RELEASE, &interface), -22, "releasing twice");
	say("usb: packets have their own lengths and places\n");
}

static void devices(void)
{
	long file, other;
	half interface = 0, abilities = 0;
	static struct urb read;
	static byte room[8];
	int looks;

	/* They come once the host's program answered, which the start does not wait for. */
	for (looks = 0; is_none(file = opens("/dev/first")); looks++) {
		if (looks == LOOKS)
			fail("no device came", "");
		rest();
	}
	if (file < 0)
		fail("the device does not open", "");
	described(file);
	wants(asks(file, ABILITIES, &abilities), 0, "what it can");
	if (!(abilities & 0x10))
		fail("what is done is not reaped later", "");
	/* This is the first that the host opens it for. */
	counts(file, 1, 0, 0, "at first");
	say("usb: the host opened the device for its first transfer\n");
	transfers(file);

	other = opens("/dev/first");
	if (other < 0)
		fail("the file does not open twice", "");
	wants(asks(other, CLAIM, &interface), -EBUSY, "an interface of another file's");
	counts(other, 1, 1, 0, "with two files");
	call(CLOSE, file, 0, 0, 0, 0);
	wants(asks(other, CLAIM, &interface), 0, "an interface that was let go of");
	call(CLOSE, other, 0, 0, 0, 0);
	file = opens("/dev/first");
	counts(file, 2, 0, 0, "opened again");
	say("usb: the host has it open only while a file is\n");

	other = opens("/dev/second");
	if (other < 0)
		fail("a device of another program's has no file", "");
	wants(asks(other, CLAIM, &interface), -EBUSY, "an interface of another program's");
	wants(bulk(other, 1, room, 8, 0), -EBUSY, "a transfer on another program's");
	call(CLOSE, other, 0, 0, 0, 0);

	read.type = 3;
	read.endpoint = 0x81;
	read.buffer = room;
	read.length = 8;
	wants(asks(file, SUBMIT, &read), 0, "submitting the last");
	wants(control(file, 0x40, 2, 0, 0, 0, 0), 0, "taking it out");
	wants(reaped(file)->status, -ESHUTDOWN, "a read without its device");
	for (looks = 0; asks(file, SPEED, 0) != -ENODEV; looks++) {
		if (looks == LOOKS)
			fail("the file goes on without its device", "");
		rest();
	}
	wants(opens("/dev/first"), -ENODEV, "opening it without its device");
	call(CLOSE, file, 0, 0, 0, 0);
	other = opens("/dev/second");
	if (other < 0)
		fail("the other device is gone too", "");
	say("usb: a device that is taken out takes its file along\n");
}

void begin(void);
void begin(void)
{
	call(MKDIRAT, HERE, (long)"/dev", 0755, 0, 0);
	call(MKDIRAT, HERE, (long)"/sys", 0755, 0, 0);
	if (call(MOUNT, (long)"sysfs", (long)"/sys", (long)"sysfs", 0, 0))
		fail("sysfs", "");
	/* The numbers that Linux has for 001/002 and 001/003. Who makes the nodes is another matter in each guest. */
	if (call(MKNODAT, HERE, (long)"/dev/first", CHARACTERS | 0600, USB << 8 | 1, 0) ||
	    call(MKNODAT, HERE, (long)"/dev/second", CHARACTERS | 0600, USB << 8 | 2, 0))
		fail("the nodes", "");
	devices();
	say("usb: the device was used as a program of the host uses it\n");
	call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0);
	fail("the end", "");
}

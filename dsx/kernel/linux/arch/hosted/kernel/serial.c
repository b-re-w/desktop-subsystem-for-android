// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The serial ports that adapters on USB give the host, as terminals: /dev/ttyUSB0, and /dev/ttyACM0 for
 * an adapter of the modems' class, as Linux's own drivers name them.
 *
 * The host's driver has the adapter. The host's program "serial" (dsx_hal::serial) says which ports there are,
 * and opens one when the first program of the guest opens its terminal. When the last one closes it the host's
 * port is closed too, so what the guest does not use is any other program's of the host.
 *
 * What goes to that program and comes from it is a length in four bytes, a byte that says what it is, and its
 * fields (SERIAL_*), lowest byte first. Nothing waits here for a port: what comes is taken in by a work that
 * the connection's news starts, and all that goes is sent by one work for each port, which program's thread
 * ever it is for. So a signal parts no message, and a write that may not sleep does not.
 *
 * Programs that look for an adapter find it by its numbers in sysfs: each terminal is below an interface of a
 * device on the bus "usb", as with Linux's drivers. There is no USB here, only what the host says of the
 * adapter, so what it does not say has no file.
 */

#include <linux/device.h>
#include <linux/idr.h>
#include <linux/init.h>
#include <linux/kfifo.h>
#include <linux/list.h>
#include <linux/mutex.h>
#include <linux/net.h>
#include <linux/serial.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/tty.h>
#include <linux/tty_driver.h>
#include <linux/tty_flip.h>
#include <linux/tty_port.h>
#include <linux/uio.h>
#include <linux/unaligned.h>
#include <linux/wait.h>
#include <linux/workqueue.h>
#include <net/sock.h>

#include <asm/host.h>

#include "../net/link.h"

/* What is asked of the program. The first message on a connection is one of the first two. */
#define SERIAL_FOLLOW		0	/* say which ports there are, now and at each change */
#define SERIAL_OPEN		1	/* u32: the port of this number */
#define SERIAL_SET		2	/* u32 bits in a second; bits of data, two stops, parity, flow */
#define SERIAL_HOLD		3	/* SERIAL_DTR, SERIAL_RTS */
#define SERIAL_HOLD_DOWN	4	/* hold the line down (1), or no more */
#define SERIAL_BYTES		5
#define SERIAL_REST		6	/* read nothing more (1), or go on */

/* What it says. */
#define SERIAL_PORTS		0
#define SERIAL_OPENED		1	/* u32: 0, or an error number */
#define SERIAL_HOLDS		2	/* SERIAL_CTS and the others */
#define SERIAL_BROKE		3	/* a break */
#define SERIAL_CAME		4	/* bytes */
#define SERIAL_WRITTEN		5	/* u32: so many more are with the port */

#define SERIAL_DTR	1
#define SERIAL_RTS	2

#define SERIAL_CTS	1
#define SERIAL_DSR	2
#define SERIAL_RING	4
#define SERIAL_CARRIER	8

/* The most bytes in a message, and on their way to a port. */
#define SERIAL_PIECE	1024
#define SERIAL_WINDOW	4096
/* The longest list of ports, and how many terminals of a kind there are at most. */
#define SERIAL_LIST	(16 << 10)
#define SERIAL_MOST	64

/* The numbers Linux has for terminals of these kinds (Documentation/admin-guide/devices.txt). */
#define SERIAL_USB_MAJOR	188
#define SERIAL_MODEM_MAJOR	166

/* A connection to the host's program, and what of a message came over it. */
struct serial_link {
	struct socket *sock;
	struct wait_queue_entry news;
	struct work_struct work;
	void (*take)(struct serial_link *link, const u8 *message, u32 length);
	void (*over)(struct serial_link *link);
	u8 *bytes;
	u32 most;
	u32 have;
	bool ended;
};

/* An adapter, which one or more ports are of. Under serial_lock. */
struct serial_adapter {
	struct device dev;
	struct list_head all;
	u64 key;
	int number;
	unsigned int ports;
	u16 vendor;
	u16 product;
	char *name;
	char *serial;
};

/* What a port has to tell the host, in the order it is told. */
#define TELL_LINE	BIT(0)
#define TELL_HOLD	BIT(1)
#define TELL_DOWN	BIT(2)
#define TELL_REST	BIT(3)

struct serial_port {
	struct tty_port port;
	struct list_head all;
	u32 id;
	int number;
	bool modem;
	struct tty_driver *driver;
	struct serial_adapter *adapter;
	struct device *interface;
	struct device *between;		/* a port's own device, which Linux's drivers for ttyUSB have */

	struct serial_link link;
	struct work_struct go;
	u8 *message;			/* what `go` sends */

	/* Guards all below. While `is_open` is so there is a connection, and room for what goes. */
	spinlock_t lock;
	bool is_open;
	unsigned int tell;
	u32 rate;
	u8 line[4];
	u8 holds;
	u8 theirs;
	bool heard;			/* `theirs` was said */
	bool down;
	bool rests;
	bool stopped;
	bool gone;
	unsigned int on_the_way;
	struct async_icount count;
	wait_queue_head_t changed;	/* who waits for a change of `theirs` */
};

/* Guards the ports, the adapters and the drivers. */
static DEFINE_MUTEX(serial_lock);
static LIST_HEAD(serial_ports);
static LIST_HEAD(serial_adapters);
static struct tty_driver *serial_drivers[2];
static DEFINE_IDA(serial_usb_numbers);
static DEFINE_IDA(serial_modem_numbers);
static DEFINE_IDA(serial_adapter_numbers);

static struct ida *numbers_of(bool modem)
{
	return modem ? &serial_modem_numbers : &serial_usb_numbers;
}

/* --- A connection --- */

static int link_send(struct serial_link *link, const u8 *message, u32 length)
{
	__le32 head = cpu_to_le32(length);
	struct kvec parts[2] = {
		{ .iov_base = &head, .iov_len = sizeof(head) },
		{ .iov_base = (void *)message, .iov_len = length },
	};
	struct msghdr msg = { .msg_flags = MSG_NOSIGNAL };
	int sent = kernel_sendmsg(link->sock, &msg, parts, 2, sizeof(head) + length);

	if (sent < 0)
		return sent;
	return sent == sizeof(head) + length ? 0 : -EIO;
}

static int link_read(struct serial_link *link, u32 length, int flags)
{
	struct kvec part = { .iov_base = link->bytes + link->have, .iov_len = length };
	struct msghdr msg = {};

	return kernel_recvmsg(link->sock, &msg, &part, 1, length, flags);
}

/* Reads what is there of a message: 1 once it is whole, 0 when it is not, or an error. */
static int link_message(struct serial_link *link, int flags, u32 *length)
{
	for (;;) {
		u32 want = sizeof(__le32);
		int read;

		if (link->have >= sizeof(__le32)) {
			*length = get_unaligned_le32(link->bytes);
			if (!*length || *length > link->most)
				return -EPROTO;
			want += *length;
			if (link->have == want) {
				link->have = 0;
				return 1;
			}
		}
		read = link_read(link, want - link->have, flags);
		if (read == -EAGAIN)
			return 0;
		if (read <= 0)
			return read ?: -EPIPE;
		link->have += read;
	}
}

static void link_work(struct work_struct *work)
{
	struct serial_link *link = container_of(work, struct serial_link, work);
	u32 length;
	int whole;

	if (link->ended)
		return;
	while ((whole = link_message(link, MSG_DONTWAIT, &length)) > 0) {
		link->take(link, link->bytes + sizeof(__le32), length);
		cond_resched();
	}
	if (whole < 0) {
		link->ended = true;
		link->over(link);
	}
}

/* Called with the host's interrupt. */
static int link_news(struct wait_queue_entry *news, unsigned int mode, int sync, void *key)
{
	schedule_work(&container_of(news, struct serial_link, news)->work);
	return 0;
}

static void link_free(struct serial_link *link)
{
	if (link->sock)
		sock_release(link->sock);
	link->sock = NULL;
	kvfree(link->bytes);
	link->bytes = NULL;
}

/* Connects to the host's program, whose messages have `most` bytes at most, and says `first` to it. */
static int link_open(struct serial_link *link, u32 most, const u8 *first, u32 length)
{
	int error;

	link->have = 0;
	link->ended = false;
	link->most = most;
	link->bytes = kvmalloc(sizeof(__le32) + most, GFP_KERNEL);
	if (!link->bytes)
		return -ENOMEM;
	error = hosted_link_connect(HOSTED_SERIAL_LINK, &link->sock);
	if (error)
		link->sock = NULL;
	else
		error = link_send(link, first, length);
	if (error)
		link_free(link);
	return error;
}

/* Has `take` called for each message from now on, and `over` at the connection's end. */
static void link_listen(struct serial_link *link)
{
	init_waitqueue_func_entry(&link->news, link_news);
	add_wait_queue(sk_sleep(link->sock->sk), &link->news);
	/* What came before. */
	schedule_work(&link->work);
}

/* No message is taken from here on. */
static void link_leave(struct serial_link *link)
{
	remove_wait_queue(sk_sleep(link->sock->sk), &link->news);
	cancel_work_sync(&link->work);
}

/* --- An open port --- */

static struct serial_port *port_of(struct tty_port *port)
{
	return container_of(port, struct serial_port, port);
}

/* What is to be sent next, in `message`. Its length, or 0 when there is nothing. */
static u32 port_next(struct serial_port *it, bool *room)
{
	u8 *message = it->message;
	u32 length = 0;

	guard(spinlock_irqsave)(&it->lock);
	if (it->tell & TELL_LINE) {
		it->tell &= ~TELL_LINE;
		message[0] = SERIAL_SET;
		put_unaligned_le32(it->rate, message + 1);
		memcpy(message + 5, it->line, sizeof(it->line));
		return 5 + sizeof(it->line);
	}
	if (it->tell & TELL_HOLD) {
		it->tell &= ~TELL_HOLD;
		message[0] = SERIAL_HOLD;
		message[1] = it->holds;
		return 2;
	}
	if (it->tell & TELL_DOWN) {
		it->tell &= ~TELL_DOWN;
		message[0] = SERIAL_HOLD_DOWN;
		message[1] = it->down;
		return 2;
	}
	if (it->tell & TELL_REST) {
		it->tell &= ~TELL_REST;
		message[0] = SERIAL_REST;
		message[1] = it->rests;
		return 2;
	}
	if (!it->stopped && it->on_the_way < SERIAL_WINDOW)
		length = kfifo_out(&it->port.xmit_fifo, message + 1,
				   min(SERIAL_PIECE, SERIAL_WINDOW - it->on_the_way));
	if (!length)
		return 0;
	message[0] = SERIAL_BYTES;
	it->on_the_way += length;
	it->count.tx += length;
	*room = true;
	return length + 1;
}

static void port_go(struct work_struct *work)
{
	struct serial_port *it = container_of(work, struct serial_port, go);
	bool room = false;
	u32 length;

	while ((length = port_next(it, &room)))
		/* An end is what the other work finds. */
		if (link_send(&it->link, it->message, length))
			break;
	if (room)
		tty_port_tty_wakeup(&it->port);
}

/* Has what there is go. With the lock held: once a port is not open the work never starts again. */
static void port_start(struct serial_port *it)
{
	if (it->is_open)
		schedule_work(&it->go);
}

/* Has the host told of `what`, which was just changed, before this returns. */
static void port_tell(struct serial_port *it, unsigned int what)
{
	scoped_guard(spinlock_irqsave, &it->lock) {
		it->tell |= what;
		port_start(it);
	}
	/* A program that lets go of a line and holds it again means both. */
	flush_work(&it->go);
}

static void port_heard(struct serial_port *it, u8 theirs)
{
	unsigned long flags;
	u8 other;

	spin_lock_irqsave(&it->lock, flags);
	other = it->heard ? it->theirs ^ theirs : 0;
	it->theirs = theirs;
	it->heard = true;
	it->count.cts += !!(other & SERIAL_CTS);
	it->count.dsr += !!(other & SERIAL_DSR);
	it->count.dcd += !!(other & SERIAL_CARRIER);
	/* A ring is counted at its end. */
	it->count.rng += !!(other & ~theirs & SERIAL_RING);
	spin_unlock_irqrestore(&it->lock, flags);

	wake_up_interruptible(&it->changed);
	if (theirs & SERIAL_CARRIER)
		wake_up_interruptible(&it->port.open_wait);
	else if (other & SERIAL_CARRIER)
		/* Only a program that asked for that (no CLOCAL). */
		tty_port_tty_hangup(&it->port, true);
}

static void port_take(struct serial_link *link, const u8 *message, u32 length)
{
	struct serial_port *it = container_of(link, struct serial_port, link);
	const u8 *bytes = message + 1;
	unsigned long flags;
	size_t put;

	length--;
	switch (message[0]) {
	case SERIAL_HOLDS:
		if (length == 1)
			port_heard(it, bytes[0]);
		break;
	case SERIAL_BROKE:
		it->count.brk++;
		tty_insert_flip_char(&it->port, 0, TTY_BREAK);
		tty_flip_buffer_push(&it->port);
		break;
	case SERIAL_CAME:
		it->count.rx += length;
		put = tty_insert_flip_string(&it->port, bytes, length);
		it->count.buf_overrun += length - put;
		tty_flip_buffer_push(&it->port);
		break;
	case SERIAL_WRITTEN:
		if (length != sizeof(__le32))
			break;
		spin_lock_irqsave(&it->lock, flags);
		it->on_the_way -= min(it->on_the_way, get_unaligned_le32(bytes));
		port_start(it);
		spin_unlock_irqrestore(&it->lock, flags);
		/* Who waits for the last byte to go too. */
		tty_port_tty_wakeup(&it->port);
		break;
	}
}

/* The adapter was taken out, or the host's program let go of the port. */
static void port_over(struct serial_link *link)
{
	struct serial_port *it = container_of(link, struct serial_port, link);

	tty_port_tty_hangup(&it->port, false);
}

/* How bytes go over the wire, of what a program set. */
static void port_line(struct serial_port *it, struct tty_struct *tty)
{
	unsigned int flag = tty->termios.c_cflag;
	u32 rate = tty_get_baud_rate(tty);
	unsigned long flags;

	spin_lock_irqsave(&it->lock, flags);
	/* 0 hangs up and changes nothing else. */
	if (rate)
		it->rate = rate;
	it->line[0] = tty_get_char_size(flag);
	it->line[1] = !!(flag & CSTOPB);
	it->line[2] = !(flag & PARENB) ? 0 :
		      flag & CMSPAR ? (flag & PARODD ? 3 : 4) : (flag & PARODD ? 1 : 2);
	it->line[3] = !!(flag & CRTSCTS);
	spin_unlock_irqrestore(&it->lock, flags);
}

/* The first program opens the terminal. Under the port's mutex, as port_shutdown() is. */
static int port_activate(struct tty_port *port, struct tty_struct *tty)
{
	struct serial_port *it = port_of(port);
	u8 first[5] = { SERIAL_OPEN };
	u32 length;
	int error;

	if (READ_ONCE(it->gone))
		return -ENODEV;
	it->message = kmalloc(1 + SERIAL_PIECE, GFP_KERNEL);
	if (!it->message)
		return -ENOMEM;
	error = tty_port_alloc_xmit_buf(port);
	if (error)
		goto no_room;
	put_unaligned_le32(it->id, first + 1);
	error = link_open(&it->link, 1 + SERIAL_PIECE, first, sizeof(first));
	if (error)
		goto no_link;
	error = link_message(&it->link, 0, &length);
	if (error > 0) {
		const u8 *said = it->link.bytes + sizeof(__le32);

		error = -EPROTO;
		if (length == 5 && said[0] == SERIAL_OPENED) {
			u32 why = get_unaligned_le32(said + 1);

			error = why < MAX_ERRNO ? -(int)why : -EIO;
		}
	}
	if (error)
		goto no_port;

	it->tell = 0;
	it->on_the_way = 0;
	it->theirs = 0;
	it->heard = it->down = it->rests = it->stopped = false;
	it->rate = 9600;
	port_line(it, tty);
	link_listen(&it->link);
	scoped_guard(spinlock_irqsave, &it->lock) {
		it->tell = TELL_LINE;
		it->is_open = true;
		port_start(it);
	}
	return 0;
no_port:
	link_free(&it->link);
no_link:
	tty_port_free_xmit_buf(port);
no_room:
	kfree(it->message);
	it->message = NULL;
	return error;
}

static void port_shutdown(struct tty_port *port)
{
	struct serial_port *it = port_of(port);

	scoped_guard(spinlock_irqsave, &it->lock)
		it->is_open = false;
	link_leave(&it->link);
	/* DTR and RTS, which the terminal let go of just before, are told of. */
	flush_work(&it->go);
	link_free(&it->link);
	tty_port_free_xmit_buf(port);
	kfree(it->message);
	it->message = NULL;
	it->on_the_way = 0;
	wake_up_interruptible(&it->changed);
}

static bool port_carrier(struct tty_port *port)
{
	return READ_ONCE(port_of(port)->theirs) & SERIAL_CARRIER;
}

static void port_holds(struct serial_port *it, u8 set, u8 clear)
{
	unsigned long flags;

	spin_lock_irqsave(&it->lock, flags);
	it->holds = (it->holds & ~clear) | set;
	spin_unlock_irqrestore(&it->lock, flags);
	port_tell(it, TELL_HOLD);
}

static void port_dtr_rts(struct tty_port *port, bool on)
{
	const u8 both = SERIAL_DTR | SERIAL_RTS;

	port_holds(port_of(port), on ? both : 0, on ? 0 : both);
}

/* Nobody has the port, nor its terminal. */
static void port_destruct(struct tty_port *port)
{
	struct serial_port *it = port_of(port);

	ida_free(numbers_of(it->modem), it->number);
	kfree(it);
}

static const struct tty_port_operations port_ops = {
	.activate	= port_activate,
	.shutdown	= port_shutdown,
	.carrier_raised	= port_carrier,
	.dtr_rts	= port_dtr_rts,
	.destruct	= port_destruct,
};

/* --- The terminals --- */

static int serial_install(struct tty_driver *driver, struct tty_struct *tty)
{
	struct serial_port *it, *found = NULL;
	int error;

	mutex_lock(&serial_lock);
	list_for_each_entry(it, &serial_ports, all)
		if (it->driver == driver && it->number == tty->index)
			found = it;
	/* The terminal has it until serial_cleanup(). */
	if (found)
		tty_port_get(&found->port);
	mutex_unlock(&serial_lock);
	if (!found)
		return -ENODEV;
	error = tty_port_install(&found->port, driver, tty);
	if (error) {
		tty_port_put(&found->port);
		return error;
	}
	tty->driver_data = found;
	return 0;
}

static void serial_cleanup(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;

	tty->driver_data = NULL;
	if (it)
		tty_port_put(&it->port);
}

static int serial_open(struct tty_struct *tty, struct file *file)
{
	struct serial_port *it = tty->driver_data;

	return tty_port_open(&it->port, tty, file);
}

static void serial_close(struct tty_struct *tty, struct file *file)
{
	struct serial_port *it = tty->driver_data;

	/* None where the terminal was not made. */
	if (it)
		tty_port_close(&it->port, tty, file);
}

static void serial_hangup(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;

	tty_port_hangup(&it->port);
}

static ssize_t serial_write(struct tty_struct *tty, const u8 *bytes, size_t length)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	if (!it->is_open)
		return -EIO;
	length = kfifo_in(&it->port.xmit_fifo, bytes, length);
	port_start(it);
	return length;
}

static unsigned int serial_write_room(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	return it->is_open ? kfifo_avail(&it->port.xmit_fifo) : 0;
}

static unsigned int serial_chars_in_buffer(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	return it->is_open ? kfifo_len(&it->port.xmit_fifo) + it->on_the_way : 0;
}

/* What is not with the host yet. */
static void serial_flush_buffer(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;
	unsigned long flags;

	spin_lock_irqsave(&it->lock, flags);
	if (it->is_open)
		kfifo_reset(&it->port.xmit_fifo);
	spin_unlock_irqrestore(&it->lock, flags);
	tty_wakeup(tty);
}

/* Has the host read no more, or go on. Its driver has the other side wait then, if it was set to. */
static void serial_rest(struct tty_struct *tty, bool rests)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	it->rests = rests;
	it->tell |= TELL_REST;
	port_start(it);
}

static void serial_throttle(struct tty_struct *tty)
{
	serial_rest(tty, true);
}

static void serial_unthrottle(struct tty_struct *tty)
{
	serial_rest(tty, false);
}

/* The other side sent XOFF, or a program stopped the output. Called with interrupts off. */
static void serial_stop(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	it->stopped = true;
}

static void serial_start(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	it->stopped = false;
	port_start(it);
}

static void serial_set_termios(struct tty_struct *tty, const struct ktermios *old)
{
	const u8 both = SERIAL_DTR | SERIAL_RTS;
	struct serial_port *it = tty->driver_data;

	port_line(it, tty);
	port_tell(it, TELL_LINE);
	if (!C_BAUD(tty))
		port_holds(it, 0, both);
	else if (old && !(old->c_cflag & CBAUD))
		port_holds(it, both, 0);
}

static int serial_break(struct tty_struct *tty, int state)
{
	struct serial_port *it = tty->driver_data;
	unsigned long flags;

	spin_lock_irqsave(&it->lock, flags);
	it->down = state != 0;
	spin_unlock_irqrestore(&it->lock, flags);
	port_tell(it, TELL_DOWN);
	return 0;
}

static int serial_tiocmget(struct tty_struct *tty)
{
	struct serial_port *it = tty->driver_data;
	u8 holds = READ_ONCE(it->holds), theirs = READ_ONCE(it->theirs);

	return (holds & SERIAL_DTR ? TIOCM_DTR : 0) | (holds & SERIAL_RTS ? TIOCM_RTS : 0) |
	       (theirs & SERIAL_CTS ? TIOCM_CTS : 0) | (theirs & SERIAL_DSR ? TIOCM_DSR : 0) |
	       (theirs & SERIAL_RING ? TIOCM_RI : 0) | (theirs & SERIAL_CARRIER ? TIOCM_CD : 0);
}

static u8 of_tiocm(unsigned int lines)
{
	return (lines & TIOCM_DTR ? SERIAL_DTR : 0) | (lines & TIOCM_RTS ? SERIAL_RTS : 0);
}

static int serial_tiocmset(struct tty_struct *tty, unsigned int set, unsigned int clear)
{
	port_holds(tty->driver_data, of_tiocm(set), of_tiocm(clear));
	return 0;
}

/* Whether one of `lines` changed since `before`, which is what was counted by then. */
static bool port_changed(struct serial_port *it, unsigned long lines, struct async_icount *before)
{
	struct async_icount now;
	bool changed;

	guard(spinlock_irqsave)(&it->lock);
	now = it->count;
	changed = (lines & TIOCM_RI && now.rng != before->rng) ||
		  (lines & TIOCM_DSR && now.dsr != before->dsr) ||
		  (lines & TIOCM_CD && now.dcd != before->dcd) ||
		  (lines & TIOCM_CTS && now.cts != before->cts);
	*before = now;
	return changed;
}

static int serial_ioctl(struct tty_struct *tty, unsigned int command, unsigned long argument)
{
	struct serial_port *it = tty->driver_data;
	struct async_icount before;
	bool changed = false;
	int error;

	if (command != TIOCMIWAIT)
		return -ENOIOCTLCMD;
	scoped_guard(spinlock_irqsave, &it->lock)
		before = it->count;
	error = wait_event_interruptible(it->changed,
					 (changed = port_changed(it, argument, &before)) ||
					 READ_ONCE(it->gone) ||
					 !READ_ONCE(it->is_open));
	if (error)
		return error;
	return changed ? 0 : -EIO;
}

static int serial_get_icount(struct tty_struct *tty, struct serial_icounter_struct *to)
{
	struct serial_port *it = tty->driver_data;

	guard(spinlock_irqsave)(&it->lock);
	to->cts = it->count.cts;
	to->dsr = it->count.dsr;
	to->rng = it->count.rng;
	to->dcd = it->count.dcd;
	to->rx = it->count.rx;
	to->tx = it->count.tx;
	to->brk = it->count.brk;
	to->buf_overrun = it->count.buf_overrun;
	return 0;
}

static const struct tty_operations serial_ops = {
	.install	= serial_install,
	.cleanup	= serial_cleanup,
	.open		= serial_open,
	.close		= serial_close,
	.hangup		= serial_hangup,
	.write		= serial_write,
	.write_room	= serial_write_room,
	.chars_in_buffer = serial_chars_in_buffer,
	.flush_buffer	= serial_flush_buffer,
	.throttle	= serial_throttle,
	.unthrottle	= serial_unthrottle,
	.stop		= serial_stop,
	.start		= serial_start,
	.set_termios	= serial_set_termios,
	.break_ctl	= serial_break,
	.tiocmget	= serial_tiocmget,
	.tiocmset	= serial_tiocmset,
	.ioctl		= serial_ioctl,
	.get_icount	= serial_get_icount,
};

/* --- What sysfs says of an adapter --- */

static struct serial_adapter *adapter_of(struct device *dev)
{
	return container_of(dev, struct serial_adapter, dev);
}

static const struct bus_type usb_bus = { .name = "usb" };
static const struct bus_type between_bus = { .name = "usb-serial" };

/* The host's USB is one bus here. */
static ssize_t busnum_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "1\n");
}
static DEVICE_ATTR_RO(busnum);

static ssize_t devnum_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%d\n", adapter_of(dev)->number);
}
static DEVICE_ATTR_RO(devnum);

static ssize_t idVendor_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%04x\n", adapter_of(dev)->vendor);
}
static DEVICE_ATTR_RO(idVendor);

static ssize_t idProduct_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%04x\n", adapter_of(dev)->product);
}
static DEVICE_ATTR_RO(idProduct);

static ssize_t product_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%s\n", adapter_of(dev)->name);
}
static DEVICE_ATTR_RO(product);

static ssize_t serial_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%s\n", adapter_of(dev)->serial);
}
static DEVICE_ATTR_RO(serial);

static struct attribute *adapter_attrs[] = {
	&dev_attr_busnum.attr, &dev_attr_devnum.attr, &dev_attr_idVendor.attr,
	&dev_attr_idProduct.attr, &dev_attr_product.attr, &dev_attr_serial.attr, NULL,
};

/* Only what the host says. */
static umode_t adapter_visible(struct kobject *kobj, struct attribute *attr, int at)
{
	struct serial_adapter *it = adapter_of(kobj_to_dev(kobj));

	if (attr == &dev_attr_product.attr && !it->name[0])
		return 0;
	if (attr == &dev_attr_serial.attr && !it->serial[0])
		return 0;
	return attr->mode;
}

static const struct attribute_group adapter_group = {
	.attrs		= adapter_attrs,
	.is_visible	= adapter_visible,
};
__ATTRIBUTE_GROUPS(adapter);

static int adapter_uevent(const struct device *dev, struct kobj_uevent_env *env)
{
	const struct serial_adapter *it = container_of_const(dev, struct serial_adapter, dev);

	return add_uevent_var(env, "PRODUCT=%x/%x/0", it->vendor, it->product);
}

static void adapter_release(struct device *dev)
{
	struct serial_adapter *it = adapter_of(dev);

	ida_free(&serial_adapter_numbers, it->number);
	kfree(it->name);
	kfree(it->serial);
	kfree(it);
}

static const struct device_type adapter_type = {
	.name		= "usb_device",
	.groups		= adapter_groups,
	.uevent		= adapter_uevent,
	.release	= adapter_release,
};

/* An interface, whose number and class are what it is made with. */
struct serial_interface {
	struct device dev;
	u8 number;
	bool modem;
};

static struct serial_interface *interface_of(struct device *dev)
{
	return container_of(dev, struct serial_interface, dev);
}

static ssize_t bInterfaceNumber_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%02x\n", interface_of(dev)->number);
}
static DEVICE_ATTR_RO(bInterfaceNumber);

/* Communications, or a vendor's own. */
static ssize_t bInterfaceClass_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%s\n", interface_of(dev)->modem ? "02" : "ff");
}
static DEVICE_ATTR_RO(bInterfaceClass);

static struct attribute *interface_attrs[] = {
	&dev_attr_bInterfaceNumber.attr, &dev_attr_bInterfaceClass.attr, NULL,
};
ATTRIBUTE_GROUPS(interface);

static void interface_release(struct device *dev)
{
	kfree(interface_of(dev));
}

static const struct device_type interface_type = {
	.name		= "usb_interface",
	.groups		= interface_groups,
	.release	= interface_release,
};

static void between_release(struct device *dev)
{
	kfree(dev);
}

/* --- The ports there are. All under serial_lock. --- */

/* A port as the host says it. The texts are in the message. */
struct serial_said {
	u32 id;
	u64 adapter;
	bool modem;
	u8 interface;
	u16 vendor;
	u16 product;
	const u8 *name;
	u8 name_length;
	const u8 *serial;
	u8 serial_length;
};

static bool take_text(const u8 **at, const u8 *end, const u8 **text, u8 *length)
{
	if (*at == end || end - *at - 1 < **at)
		return false;
	*length = **at;
	*text = *at + 1;
	*at += 1 + *length;
	return true;
}

/* The port at `*at`, which moves behind it. */
static bool take_said(const u8 **at, const u8 *end, struct serial_said *said)
{
	const u8 *here = *at;

	if (end - here < 18)
		return false;
	said->id = get_unaligned_le32(here);
	said->adapter = get_unaligned_le64(here + 4);
	said->modem = here[12];
	said->interface = here[13];
	said->vendor = get_unaligned_le16(here + 14);
	said->product = get_unaligned_le16(here + 16);
	*at = here + 18;
	return take_text(at, end, &said->name, &said->name_length) &&
	       take_text(at, end, &said->serial, &said->serial_length);
}

static struct tty_driver *driver_of(bool modem)
{
	struct tty_driver *driver = serial_drivers[modem];
	int error;

	if (driver)
		return driver;
	driver = tty_alloc_driver(SERIAL_MOST, TTY_DRIVER_REAL_RAW | TTY_DRIVER_DYNAMIC_DEV);
	if (IS_ERR(driver))
		return driver;
	driver->driver_name = modem ? "cdc_acm" : "usbserial";
	driver->name = modem ? "ttyACM" : "ttyUSB";
	driver->major = modem ? SERIAL_MODEM_MAJOR : SERIAL_USB_MAJOR;
	driver->type = TTY_DRIVER_TYPE_SERIAL;
	driver->subtype = SERIAL_TYPE_NORMAL;
	driver->init_termios = tty_std_termios;
	driver->init_termios.c_cflag = B9600 | CS8 | CREAD | HUPCL | CLOCAL;
	tty_set_operations(driver, &serial_ops);
	error = tty_register_driver(driver);
	if (error) {
		tty_driver_kref_put(driver);
		return ERR_PTR(error);
	}
	serial_drivers[modem] = driver;
	return driver;
}

/* What the adapters are below, so that a policy of the guest's names them all by one folder. */
static struct device *serial_root;

static struct serial_adapter *adapter_get(const struct serial_said *said)
{
	struct serial_adapter *it;
	int error;

	list_for_each_entry(it, &serial_adapters, all) {
		if (it->key == said->adapter) {
			it->ports++;
			return it;
		}
	}
	if (!serial_root) {
		struct device *root = root_device_register("host-usb");

		if (IS_ERR(root))
			return ERR_CAST(root);
		serial_root = root;
	}
	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return ERR_PTR(-ENOMEM);
	it->number = ida_alloc_range(&serial_adapter_numbers, 2, 127, GFP_KERNEL);
	if (it->number < 0) {
		error = it->number;
		kfree(it);
		return ERR_PTR(error);
	}
	it->key = said->adapter;
	it->ports = 1;
	it->vendor = said->vendor;
	it->product = said->product;
	it->name = kstrndup(said->name, said->name_length, GFP_KERNEL);
	it->serial = kstrndup(said->serial, said->serial_length, GFP_KERNEL);
	device_initialize(&it->dev);
	it->dev.bus = &usb_bus;
	it->dev.type = &adapter_type;
	it->dev.parent = serial_root;
	error = it->name && it->serial ? dev_set_name(&it->dev, "1-%d", it->number) : -ENOMEM;
	error = error ?: device_add(&it->dev);
	if (error) {
		put_device(&it->dev);
		return ERR_PTR(error);
	}
	list_add(&it->all, &serial_adapters);
	return it;
}

static void adapter_put(struct serial_adapter *it)
{
	if (--it->ports)
		return;
	list_del(&it->all);
	device_unregister(&it->dev);
}

static struct device *interface_make(struct serial_adapter *adapter, const struct serial_said *said)
{
	struct serial_interface *it = kzalloc(sizeof(*it), GFP_KERNEL);
	int error;

	if (!it)
		return ERR_PTR(-ENOMEM);
	it->number = said->interface;
	it->modem = said->modem;
	device_initialize(&it->dev);
	it->dev.bus = &usb_bus;
	it->dev.type = &interface_type;
	it->dev.parent = &adapter->dev;
	error = dev_set_name(&it->dev, "%s:1.%u", dev_name(&adapter->dev), said->interface);
	error = error ?: device_add(&it->dev);
	if (error) {
		put_device(&it->dev);
		return ERR_PTR(error);
	}
	return &it->dev;
}

static struct device *between_make(struct device *interface, int number)
{
	struct device *it = kzalloc(sizeof(*it), GFP_KERNEL);
	int error;

	if (!it)
		return ERR_PTR(-ENOMEM);
	device_initialize(it);
	it->bus = &between_bus;
	it->parent = interface;
	it->release = between_release;
	error = dev_set_name(it, "ttyUSB%d", number);
	error = error ?: device_add(it);
	if (error) {
		put_device(it);
		return ERR_PTR(error);
	}
	return it;
}

static int port_add(const struct serial_said *said)
{
	struct serial_port *it;
	struct device *dev;
	int error;

	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return -ENOMEM;
	it->id = said->id;
	it->modem = said->modem;
	/* The terminal of an adapter that was taken out keeps its number while a program has it. */
	it->number = ida_alloc_max(numbers_of(it->modem), SERIAL_MOST - 1, GFP_KERNEL);
	if (it->number < 0) {
		error = it->number;
		kfree(it);
		return error;
	}
	spin_lock_init(&it->lock);
	init_waitqueue_head(&it->changed);
	INIT_WORK(&it->go, port_go);
	INIT_WORK(&it->link.work, link_work);
	it->link.take = port_take;
	it->link.over = port_over;
	tty_port_init(&it->port);
	it->port.ops = &port_ops;

	it->driver = driver_of(it->modem);
	error = PTR_ERR_OR_ZERO(it->driver);
	if (error)
		goto no_driver;
	it->adapter = adapter_get(said);
	error = PTR_ERR_OR_ZERO(it->adapter);
	if (error)
		goto no_driver;
	it->interface = interface_make(it->adapter, said);
	error = PTR_ERR_OR_ZERO(it->interface);
	if (error)
		goto no_interface;
	if (!it->modem) {
		it->between = between_make(it->interface, it->number);
		error = PTR_ERR_OR_ZERO(it->between);
		if (error)
			goto no_between;
	}
	/* A program that hears of the terminal finds the port. */
	list_add(&it->all, &serial_ports);
	dev = tty_port_register_device(&it->port, it->driver, it->number,
				       it->between ?: it->interface);
	error = PTR_ERR_OR_ZERO(dev);
	if (!error)
		return 0;
	list_del(&it->all);
	if (it->between)
		device_unregister(it->between);
no_between:
	device_unregister(it->interface);
no_interface:
	adapter_put(it->adapter);
no_driver:
	tty_port_put(&it->port);
	return error;
}

static void port_remove(struct serial_port *it)
{
	list_del(&it->all);
	WRITE_ONCE(it->gone, true);
	wake_up_interruptible(&it->changed);
	tty_port_tty_hangup(&it->port, false);
	tty_port_unregister_device(&it->port, it->driver, it->number);
	if (it->between)
		device_unregister(it->between);
	device_unregister(it->interface);
	adapter_put(it->adapter);
	tty_port_put(&it->port);
}

/* Whether the list from `at` to `end` has the port `id`. */
static bool is_said(const u8 *at, const u8 *end, u32 id)
{
	struct serial_said said;

	while (at < end && take_said(&at, end, &said))
		if (said.id == id)
			return true;
	return false;
}

static void ports_take(struct serial_link *link, const u8 *message, u32 length)
{
	const u8 *at = message + 1, *end = message + length;
	struct serial_port *it, *next;
	struct serial_said said;

	if (message[0] != SERIAL_PORTS)
		return;
	guard(mutex)(&serial_lock);
	list_for_each_entry_safe(it, next, &serial_ports, all)
		if (!is_said(at, end, it->id))
			port_remove(it);
	while (at < end && take_said(&at, end, &said)) {
		bool known = false;
		int error;

		list_for_each_entry(it, &serial_ports, all)
			known |= it->id == said.id;
		error = known ? 0 : port_add(&said);
		if (error)
			pr_warn("hosted: a serial port of the host's (%04x:%04x) has no terminal: %d\n",
				said.vendor, said.product, error);
	}
}

static void ports_over(struct serial_link *link)
{
	struct serial_port *it, *next;

	guard(mutex)(&serial_lock);
	list_for_each_entry_safe(it, next, &serial_ports, all)
		port_remove(it);
}

static struct serial_link serial_follows = {
	.work	= __WORK_INITIALIZER(serial_follows.work, link_work),
	.take	= ports_take,
	.over	= ports_over,
};

static void serial_follow(struct work_struct *work)
{
	const u8 first[] = { SERIAL_FOLLOW };
	int error = link_open(&serial_follows, SERIAL_LIST, first, sizeof(first));

	if (error)
		pr_warn("hosted: the host's serial ports are not known: %d\n", error);
	else
		link_listen(&serial_follows);
}
static DECLARE_WORK(serial_following, serial_follow);

static int __init serial_init(void)
{
	unsigned long index, length;
	char name[64];
	int error;

	for (index = 0; (length = hosted_host->link_name(index, name, sizeof(name))); index++)
		if (length == strlen(HOSTED_SERIAL_LINK) &&
		    !memcmp(name, HOSTED_SERIAL_LINK, length))
			break;
	/* A host without such a program has none for the guest. */
	if (!length)
		return 0;
	error = bus_register(&usb_bus);
	if (error)
		return error;
	error = bus_register(&between_bus);
	if (error) {
		bus_unregister(&usb_bus);
		return error;
	}
	/* The host answers in its own time, and the start does not wait for it. */
	schedule_work(&serial_following);
	return 0;
}
device_initcall(serial_init);

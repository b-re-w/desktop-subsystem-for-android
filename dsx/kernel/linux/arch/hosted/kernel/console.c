// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The terminal behind /dev/console: what a process writes to it goes to wherever the host
 * process shows the kernel's own messages. The kernel opens it for its first program, as the
 * program's input, output and errors.
 *
 * What is typed for it comes from the host: the host keeps the bytes and raises an interrupt,
 * and the kernel takes them into the terminal, which hands them to whoever reads it. Bytes
 * that come before the terminal is open wait at the host until it opens.
 */

#include <linux/console.h>
#include <linux/init.h>
#include <linux/spinlock.h>
#include <linux/tty_flip.h>
#include <linux/tty.h>
#include <linux/tty_driver.h>
#include <linux/tty_port.h>

#include <asm/host.h>

/* What the terminal says it can take at once. The host takes any length, at once. */
#define HOSTED_TTY_ROOM	4096

static struct tty_driver *hosted_tty_driver;
static struct tty_port hosted_tty_port;
/* The interrupt and the terminal's opening both take bytes in; one at a time does. */
static DEFINE_SPINLOCK(hosted_input_lock);

/* The port is no hardware: there is nothing to turn on, to turn off or to wait for. */
static const struct tty_port_operations hosted_tty_port_ops = {
};

void hosted_console_input(void)
{
	u8 bytes[64];
	unsigned long length, flags;

	if (!tty_port_initialized(&hosted_tty_port))
		return;
	spin_lock_irqsave(&hosted_input_lock, flags);
	while ((length = hosted_host->input((char *)bytes, sizeof(bytes))) != 0)
		tty_insert_flip_string(&hosted_tty_port, bytes, length);
	spin_unlock_irqrestore(&hosted_input_lock, flags);
	tty_flip_buffer_push(&hosted_tty_port);
}

static int hosted_tty_open(struct tty_struct *tty, struct file *file)
{
	int error = tty_port_open(&hosted_tty_port, tty, file);

	/* What was typed before the terminal opened. */
	if (!error)
		hosted_console_input();
	return error;
}

static void hosted_tty_close(struct tty_struct *tty, struct file *file)
{
	tty_port_close(&hosted_tty_port, tty, file);
}

static void hosted_tty_hangup(struct tty_struct *tty)
{
	tty_port_hangup(&hosted_tty_port);
}

static ssize_t hosted_tty_write(struct tty_struct *tty, const u8 *text, size_t length)
{
	hosted_host->print((const char *)text, length);
	return length;
}

static unsigned int hosted_tty_write_room(struct tty_struct *tty)
{
	return HOSTED_TTY_ROOM;
}

static const struct tty_operations hosted_tty_ops = {
	.open		= hosted_tty_open,
	.close		= hosted_tty_close,
	.hangup		= hosted_tty_hangup,
	.write		= hosted_tty_write,
	.write_room	= hosted_tty_write_room,
};

/* The terminal of the kernel's console, once there is one: /dev/console opens it. */
struct tty_driver *hosted_console_device(struct console *console, int *index)
{
	*index = 0;
	return hosted_tty_driver;
}

static int __init hosted_tty_init(void)
{
	struct tty_driver *driver;
	int error;

	driver = tty_alloc_driver(1, TTY_DRIVER_REAL_RAW);
	if (IS_ERR(driver))
		return PTR_ERR(driver);
	driver->driver_name = "hosted";
	driver->name = "ttyH";
	driver->type = TTY_DRIVER_TYPE_SERIAL;
	driver->subtype = SERIAL_TYPE_NORMAL;
	driver->init_termios = tty_std_termios;
	tty_set_operations(driver, &hosted_tty_ops);
	tty_port_init(&hosted_tty_port);
	hosted_tty_port.ops = &hosted_tty_port_ops;
	tty_port_link_device(&hosted_tty_port, driver, 0);
	error = tty_register_driver(driver);
	if (error) {
		tty_driver_kref_put(driver);
		tty_port_destroy(&hosted_tty_port);
		return error;
	}
	hosted_tty_driver = driver;
	return 0;
}
device_initcall(hosted_tty_init);

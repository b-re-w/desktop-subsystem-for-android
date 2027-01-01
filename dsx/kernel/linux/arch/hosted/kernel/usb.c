// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's devices on USB, as device files: /dev/bus/usb/001/NNN, which programs of the guest use as they use those
 * of Linux's own USB (usbfs: include/uapi/linux/usbdevice_fs.h, Documentation/driver-api/usb/usb.rst).
 *
 * The host's program "usb" (dsx_hal::usb) says which devices there are, with their descriptors, which the
 * host had read anyway. To open a file and to read those asks the host for nothing. Only the first
 * transfer, or the first interface that is claimed, has the host open the device for this file, over a connection of
 * the file's own, and the host lets go of it when the file is closed. What the host does not open, as another
 * program or a driver of the host's has it, is busy.
 *
 * There is no controller and no bus here, and no driver of the guest's for a device: what a transfer is made of
 * goes to the host as it was asked for, and its end comes back. Nothing waits but who asked to.
 *
 * What goes to that program and comes from it is a message of a byte that says what it is and its fields (USB_*),
 * lowest byte first.
 */

#include <linux/cdev.h>
#include <linux/compat.h>
#include <linux/cred.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mutex.h>
#include <linux/nospec.h>
#include <linux/pid.h>
#include <linux/poll.h>
#include <linux/sched/signal.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/uaccess.h>
#include <linux/unaligned.h>
#include <linux/usbdevice_fs.h>
#include <linux/wait.h>

#include "../net/link.h"
#include "program_link.h"
#include "usb_bus.h"

/* What is asked of the program. The first message on a connection is one of the first two. */
#define USB_FOLLOW		0	/* say which devices there are, now and at each change */
#define USB_OPEN		1	/* u32: the device of this number */
/* All below have u32, a number for the answer, in front of what is said here. */
#define USB_CLAIM		2	/* interface */
#define USB_RELEASE		3	/* interface */
#define USB_ALTERNATE		4	/* interface, setting */
#define USB_CLEAR_HALT		5	/* endpoint */
#define USB_RESET		6
#define USB_CONFIGURE		7	/* configuration */
#define USB_CONTROL		8	/* the 8 bytes of a setup packet, and what goes out */
#define USB_TRANSFER		9	/* endpoint, USB_ENDS_SHORT and USB_MUST_FILL, u32 length, and what goes out */
#define USB_PACKETS		10	/* endpoint, u16 count, u32 length of each, and what goes out */
#define USB_CANCEL		11	/* of the one with this number; it has no answer of its own */

#define USB_ENDS_SHORT		1	/* an empty packet follows a transfer that ends with a full one */
#define USB_MUST_FILL		2	/* less than was asked for is an error */

/* What it says. */
#define USB_DEVICES		0	/* of each: u32 number, u64 key, speed, configuration, u32 and the
					 * descriptors, u32 and the texts (struct usb_described) */
#define USB_OPENED		1	/* u32: 0, or an error number */
#define USB_DONE		2	/* u32 of whom, u32 error number, u32 bytes, u16 packets, u32 bytes and u32
					 * error number of each, and what came in */

#define USB_DONE_HEAD		15
/* The longest list of devices, and the most bytes that one file has on their way, as usbfs has by default. */
#define USB_LIST		SZ_4M
#define USB_ON_THE_WAY		(SZ_16M - SZ_64K)
#define USB_PACKETS_MOST	128

#define USB_CAPABILITIES	(USBDEVFS_CAP_ZERO_PACKET | USBDEVFS_CAP_NO_PACKET_SIZE_LIM |	\
				 USBDEVFS_CAP_REAP_AFTER_DISCONNECT | USBDEVFS_CAP_DROP_PRIVILEGES |	\
				 USBDEVFS_CAP_CONNINFO_EX)

/* A file that is open. */
struct usb_file {
	struct usb_adapter *adapter;
	struct program_link link;
	/* Guards the connection's beginning, each message that goes, and what is claimed. */
	struct mutex lock;
	bool connected;
	u64 claimed;
	bool less;		/* gave up rights (USBDEVFS_DROP_PRIVILEGES): */
	u32 may;		/* which interfaces it may claim since */

	/* Guards all below. */
	spinlock_t requests;
	struct list_head going;
	struct list_head done;	/* those that are to be reaped */
	u32 number;
	size_t on_the_way;
	bool over;
	wait_queue_head_t changed;

	/* Who is told when the device is taken out (USBDEVFS_DISCSIGNAL). */
	unsigned int signal;
	void __user *signal_context;
	struct pid *pid;
	const struct cred *cred;
	struct list_head all;	/* under usb_files_lock */
};

/* Something that was asked and has an answer to come. */
struct usb_request {
	struct list_head list;
	u32 number;
	bool is_done;
	bool is_urb;
	bool is_sent;		/* nobody reads `data` any more to send it */
	int status;
	u32 actual;
	/* What comes in is put here, of which `length` bytes were asked for. What goes out is here too. */
	u8 *data;
	u32 length;
	bool in;
	size_t counted;

	/* A program's own (struct usbdevfs_urb). */
	struct usbdevfs_urb __user *urb;
	void __user *buffer;
	struct usbdevfs_iso_packet_desc *packets;
	u32 packets_count;
	u32 packets_failed;
	unsigned int signal;
	struct pid *pid;
	const struct cred *cred;
};

static DEFINE_MUTEX(usb_files_lock);
static LIST_HEAD(usb_files);

/* --- What was asked, and its end --- */

static struct usb_request *request_make(u32 length, bool in, unsigned int packets)
{
	struct usb_request *it = kzalloc(sizeof(*it), GFP_KERNEL);

	if (!it)
		return NULL;
	it->length = length;
	it->in = in;
	if (length)
		it->data = kvmalloc(length, GFP_KERNEL);
	if (packets)
		it->packets = kcalloc(packets, sizeof(*it->packets), GFP_KERNEL);
	it->packets_count = packets;
	if ((length && !it->data) || (packets && !it->packets)) {
		kvfree(it->data);
		kfree(it->packets);
		kfree(it);
		return NULL;
	}
	return it;
}

static void request_free(struct usb_request *it)
{
	put_pid(it->pid);
	if (it->cred)
		put_cred(it->cred);
	kvfree(it->data);
	kfree(it->packets);
	kfree(it);
}

/* Gives a program its own, which another of its threads may free at once. With the file's lock held. */
static void request_give(struct usb_file *file, struct usb_request *it)
{
	lockdep_assert_held(&file->requests);
	list_move_tail(&it->list, &file->done);
	if (it->signal)
		kill_pid_usb_asyncio(it->signal, it->status, (sigval_t){ .sival_ptr = it->urb }, it->pid,
				     it->cred);
}

/* With the file's lock held. */
static void request_done(struct usb_file *file, struct usb_request *it)
{
	lockdep_assert_held(&file->requests);
	it->is_done = true;
	file->on_the_way -= it->counted;
	/* Who waits for it has it, and one that is still on its way out stays with who sends it. */
	if (!it->is_urb || !it->is_sent)
		list_del_init(&it->list);
	else
		request_give(file, it);
}

static void file_done(struct usb_file *file, const u8 *message, u32 length)
{
	u32 number = get_unaligned_le32(message + 1), error = get_unaligned_le32(message + 5);
	u32 actual = get_unaligned_le32(message + 9), packets = get_unaligned_le16(message + 13);
	const u8 *each = message + USB_DONE_HEAD, *came;
	struct usb_request *it;
	u32 at;

	if (length - USB_DONE_HEAD < packets * 8)
		return;
	came = each + packets * 8;
	length -= USB_DONE_HEAD + packets * 8;
	guard(spinlock_irqsave)(&file->requests);
	list_for_each_entry(it, &file->going, list) {
		if (it->number != number)
			continue;
		it->status = error < MAX_ERRNO ? -(int)error : -EIO;
		it->actual = min(actual, it->length);
		if (it->in)
			memcpy(it->data, came, min(length, it->length));
		if (it->in && length < it->length)
			memset(it->data + length, 0, it->length - length);
		for (at = 0; at < it->packets_count; at++) {
			struct usbdevfs_iso_packet_desc *one = &it->packets[at];
			u32 why = at < packets ? get_unaligned_le32(each + at * 8 + 4) : EIO;

			one->actual_length = at < packets ? min(get_unaligned_le32(each + at * 8), one->length) : 0;
			one->status = why < MAX_ERRNO ? -(int)why : -EIO;
			it->packets_failed += !!why;
		}
		request_done(file, it);
		wake_up_all(&file->changed);
		return;
	}
}

static void file_take(struct program_link *link, const u8 *message, u32 length)
{
	struct usb_file *file = container_of(link, struct usb_file, link);

	if (length >= USB_DONE_HEAD && message[0] == USB_DONE)
		file_done(file, message, length);
}

/* The device was taken out, or the host's program let go of it. */
static void file_over(struct program_link *link)
{
	struct usb_file *file = container_of(link, struct usb_file, link);
	struct usb_request *it, *next;

	scoped_guard(spinlock_irqsave, &file->requests) {
		file->over = true;
		list_for_each_entry_safe(it, next, &file->going, list) {
			it->status = -ESHUTDOWN;
			request_done(file, it);
		}
	}
	wake_up_all(&file->changed);
}

/* --- The connection --- */

static bool file_is_over(struct usb_file *file)
{
	return READ_ONCE(file->over) || READ_ONCE(file->adapter->gone);
}

/* Has the host open the device, if it has not for this file. With the file's mutex held. */
static int file_connect(struct usb_file *file)
{
	u8 first[5] = { USB_OPEN };
	const u8 *said;
	u32 length;
	int error;

	lockdep_assert_held(&file->lock);
	if (file_is_over(file))
		return -ENODEV;
	if (file->connected)
		return 0;
	put_unaligned_le32(file->adapter->is->id, first + 1);
	error = program_link_open(&file->link, HOSTED_USB_LINK, SZ_16M, first, sizeof(first));
	if (error)
		return error;
	error = program_link_message(&file->link, 0, &length);
	if (error > 0) {
		said = file->link.bytes + sizeof(__le32);
		error = -EPROTO;
		if (length == 5 && said[0] == USB_OPENED) {
			u32 why = get_unaligned_le32(said + 1);

			error = why < MAX_ERRNO ? -(int)why : -EIO;
		}
	}
	if (error) {
		program_link_free(&file->link);
		return error;
	}
	file->connected = true;
	program_link_listen(&file->link);
	return 0;
}

/*
 * Sends the message `head`, whose bytes 1 to 4 are for the number, and what goes out of `it`. An answer comes to `it`
 * from then on. With an error nothing was sent, and it is the caller's alone.
 */
static int request_send(struct usb_file *file, struct usb_request *it, u8 *head, u32 length)
{
	int error;

	guard(mutex)(&file->lock);
	error = file_connect(file);
	if (error)
		return error;
	scoped_guard(spinlock_irqsave, &file->requests) {
		if (file->over)
			return -ENODEV;
		if (file->on_the_way + it->counted > USB_ON_THE_WAY)
			return -ENOMEM;
		file->on_the_way += it->counted;
		it->number = ++file->number;
		list_add_tail(&it->list, &file->going);
	}
	put_unaligned_le32(it->number, head + 1);
	error = program_link_send(&file->link, head, length, it->in ? NULL : it->data,
				  it->in ? 0 : it->length);
	guard(spinlock_irqsave)(&file->requests);
	it->is_sent = true;
	if (it->is_done) {
		/* The connection ended meanwhile, which is how this one ended too, and no error here. */
		if (it->is_urb) {
			request_give(file, it);
			wake_up_all(&file->changed);
		}
		return 0;
	}
	if (!error)
		return 0;
	list_del_init(&it->list);
	file->on_the_way -= it->counted;
	return error;
}

static void request_cancel(struct usb_file *file, u32 number)
{
	u8 message[5] = { USB_CANCEL };

	put_unaligned_le32(number, message + 1);
	guard(mutex)(&file->lock);
	if (file->connected && !file_is_over(file))
		program_link_send(&file->link, message, sizeof(message), NULL, 0);
}

/*
 * Sends `it` and waits for its end, for `milliseconds` at most when that is not 0. The same as usbfs: its time
 * over, it is taken back and what came until then counts.
 */
static int request_wait(struct usb_file *file, struct usb_request *it, u8 *head, u32 length,
			unsigned int milliseconds)
{
	long left = milliseconds ? msecs_to_jiffies(milliseconds) : MAX_SCHEDULE_TIMEOUT;
	int error = request_send(file, it, head, length);

	if (error)
		return error;
	left = wait_event_interruptible_timeout(file->changed, READ_ONCE(it->is_done), left);
	if (left > 0) {
		/* Whoever said so has let go of it. */
		guard(spinlock_irqsave)(&file->requests);
		return it->status;
	}
	request_cancel(file, it->number);
	error = wait_event_killable(file->changed, READ_ONCE(it->is_done));
	guard(spinlock_irqsave)(&file->requests);
	if (error && !it->is_done) {
		/* The program ends. An answer that comes still finds nobody. */
		list_del_init(&it->list);
		file->on_the_way -= it->counted;
		return -EINTR;
	}
	if (it->status != -ENOENT)
		return it->status;
	return left ? -EINTR : -ETIMEDOUT;
}

/* Asks for something of two numbers at most, and waits until the host did it. */
static int file_ask(struct usb_file *file, u8 what, u8 one, u8 other, u32 length)
{
	struct usb_request *it = request_make(0, false, 0);
	u8 head[7] = { what, 0, 0, 0, 0, one, other };
	int error;

	if (!it)
		return -ENOMEM;
	error = request_wait(file, it, head, 5 + length, 0);
	request_free(it);
	return error;
}

/* --- What a program asks --- */

/* Whether the host has read a descriptor that is asked for, which it then says itself: -ENODATA for none. */
static int control_known(struct usb_file *file, const struct usbdevfs_ctrltransfer *asked)
{
	const struct usb_described *is = file->adapter->is;
	const u8 *at = is->descriptors, *end = at + is->length, *found = NULL;
	const struct usb_descriptor_header *next;
	u8 index = asked->wValue & 0xff, short_length = 0;
	u32 length = 0, seen = 0;

	if (asked->bRequestType != USB_DIR_IN || asked->bRequest != USB_REQ_GET_DESCRIPTOR)
		return -ENODATA;
	switch (asked->wValue >> 8) {
	case USB_DT_DEVICE:
		found = at;
		length = USB_DT_DEVICE_SIZE;
		break;
	case USB_DT_CONFIG:
		while (!found && (next = usb_next_descriptor(&at, end))) {
			if (next->bDescriptorType != USB_DT_CONFIG || next->bLength < USB_DT_CONFIG_SIZE ||
			    seen++ != index)
				continue;
			found = (const u8 *)next;
			length = min_t(u32, end - found,
				       le16_to_cpu(((const struct usb_config_descriptor *)next)->wTotalLength));
		}
		break;
	case USB_DT_STRING:
		found = usb_described_text(is, index, asked->wIndex, &short_length);
		length = short_length;
		/* What the host did not read, the device says to who has it already. Nobody else has it opened. */
		if (!found && !READ_ONCE(file->connected))
			return -EPIPE;
		break;
	}
	if (!found)
		return -ENODATA;
	length = min_t(u32, length, asked->wLength);
	return copy_to_user(asked->data, found, length) ? -EFAULT : length;
}

/* `setup` is a setup packet, as far as the length, which `it` has. */
static void control_head(u8 *head, const u8 *setup)
{
	head[0] = USB_CONTROL;
	memcpy(head + 5, setup, 8);
}

static int usb_control(struct usb_file *file, void __user *argument)
{
	struct usbdevfs_ctrltransfer asked;
	struct usb_request *it;
	u8 head[13], setup[8];
	int error;
	bool in;

	if (copy_from_user(&asked, argument, sizeof(asked)))
		return -EFAULT;
	error = control_known(file, &asked);
	if (error != -ENODATA)
		return error;
	if (asked.wLength > PAGE_SIZE)
		return -EINVAL;
	in = asked.bRequestType & USB_DIR_IN && asked.wLength;
	it = request_make(asked.wLength, in, 0);
	if (!it)
		return -ENOMEM;
	it->counted = asked.wLength;
	error = -EFAULT;
	if (!in && asked.wLength && copy_from_user(it->data, asked.data, asked.wLength))
		goto out;
	setup[0] = asked.bRequestType;
	setup[1] = asked.bRequest;
	put_unaligned_le16(asked.wValue, setup + 2);
	put_unaligned_le16(asked.wIndex, setup + 4);
	put_unaligned_le16(asked.wLength, setup + 6);
	control_head(head, setup);
	error = request_wait(file, it, head, sizeof(head), asked.timeout);
	if (!error)
		error = it->actual;
	if (in && error > 0 && copy_to_user(asked.data, it->data, error))
		error = -EFAULT;
out:
	request_free(it);
	return error;
}

static void transfer_head(u8 *head, u8 endpoint, u8 flags, u32 length)
{
	head[0] = USB_TRANSFER;
	head[5] = endpoint;
	head[6] = flags;
	put_unaligned_le32(length, head + 7);
}

static int usb_bulk(struct usb_file *file, void __user *argument)
{
	struct usbdevfs_bulktransfer asked;
	struct usb_request *it;
	u8 head[11];
	int error;
	bool in;

	if (copy_from_user(&asked, argument, sizeof(asked)))
		return -EFAULT;
	if (asked.ep & ~(USB_ENDPOINT_DIR_MASK | USB_ENDPOINT_NUMBER_MASK) || asked.len > INT_MAX)
		return -EINVAL;
	if (asked.len > USB_ON_THE_WAY)
		return -ENOMEM;
	in = asked.ep & USB_DIR_IN;
	it = request_make(asked.len, in, 0);
	if (!it)
		return -ENOMEM;
	it->counted = asked.len;
	error = -EFAULT;
	if (!in && asked.len && copy_from_user(it->data, asked.data, asked.len))
		goto out;
	transfer_head(head, asked.ep, 0, asked.len);
	error = request_wait(file, it, head, sizeof(head), asked.timeout);
	if (!error)
		error = it->actual;
	if (in && error > 0 && copy_to_user(asked.data, it->data, error))
		error = -EFAULT;
out:
	request_free(it);
	return error;
}

/* The message for a transfer of packets, each of which has its own length. */
static u8 *packets_head(struct usb_request *it, u8 endpoint, u32 *length)
{
	u8 *head = kmalloc(8 + 4 * it->packets_count, GFP_KERNEL);
	u32 at;

	if (!head)
		return NULL;
	head[0] = USB_PACKETS;
	head[5] = endpoint;
	put_unaligned_le16(it->packets_count, head + 6);
	for (at = 0; at < it->packets_count; at++)
		put_unaligned_le32(it->packets[at].length, head + 8 + 4 * at);
	*length = 8 + 4 * it->packets_count;
	return head;
}

static int usb_submit(struct usb_file *file, struct usbdevfs_urb __user *argument)
{
	u8 stack[13], *head = stack, setup[8];
	struct usbdevfs_urb asked;
	struct usb_request *it;
	u32 length, skipped = 0, at;
	int error, packets = 0;
	u64 all = 0;
	bool in;

	if (copy_from_user(&asked, argument, sizeof(asked)))
		return -EFAULT;
	if (asked.flags & ~(USBDEVFS_URB_ISO_ASAP | USBDEVFS_URB_SHORT_NOT_OK | USBDEVFS_URB_BULK_CONTINUATION |
			    USBDEVFS_URB_NO_FSBR | USBDEVFS_URB_ZERO_PACKET | USBDEVFS_URB_NO_INTERRUPT))
		return -EINVAL;
	if (asked.buffer_length < 0 || asked.signr > _NSIG ||
	    asked.endpoint & ~(USB_ENDPOINT_DIR_MASK | USB_ENDPOINT_NUMBER_MASK))
		return -EINVAL;
	if (asked.buffer_length > USB_ON_THE_WAY)
		return -ENOMEM;
	if (asked.buffer_length && !asked.buffer)
		return -EINVAL;
	in = asked.endpoint & USB_DIR_IN;
	length = asked.buffer_length;
	switch (asked.type) {
	case USBDEVFS_URB_TYPE_CONTROL:
		if (length < sizeof(setup))
			return -EINVAL;
		if (copy_from_user(setup, asked.buffer, sizeof(setup)))
			return -EFAULT;
		if (length < sizeof(setup) + get_unaligned_le16(setup + 6))
			return -EINVAL;
		length = get_unaligned_le16(setup + 6);
		in = setup[0] & USB_DIR_IN && length;
		/* What comes in and goes out is behind the packet. */
		skipped = sizeof(setup);
		break;
	case USBDEVFS_URB_TYPE_BULK:
	case USBDEVFS_URB_TYPE_INTERRUPT:
		break;
	case USBDEVFS_URB_TYPE_ISO:
		packets = asked.number_of_packets;
		if (packets < 1 || packets > USB_PACKETS_MOST)
			return -EINVAL;
		break;
	default:
		return -EINVAL;
	}
	it = request_make(length, in, packets);
	if (!it)
		return -ENOMEM;
	error = -EFAULT;
	if (packets && copy_from_user(it->packets, argument->iso_frame_desc, packets * sizeof(*it->packets)))
		goto failed;
	for (at = 0; at < packets; at++)
		all += it->packets[at].length;
	if (packets && all > length) {
		error = -EINVAL;
		goto failed;
	}
	if (!in && length && copy_from_user(it->data, asked.buffer + skipped, length))
		goto failed;

	if (asked.type == USBDEVFS_URB_TYPE_CONTROL) {
		control_head(head, setup);
		at = 13;
	} else if (packets) {
		error = -ENOMEM;
		head = packets_head(it, asked.endpoint, &at);
		if (!head)
			goto failed;
	} else {
		transfer_head(head, asked.endpoint,
			      (asked.flags & USBDEVFS_URB_ZERO_PACKET && !in ? USB_ENDS_SHORT : 0) |
			      (asked.flags & USBDEVFS_URB_SHORT_NOT_OK && in ? USB_MUST_FILL : 0), length);
		at = 11;
	}
	it->is_urb = true;
	it->urb = argument;
	it->buffer = asked.buffer + skipped;
	it->counted = length + sizeof(*it) + packets * sizeof(*it->packets);
	it->signal = asked.signr;
	if (it->signal) {
		it->pid = get_pid(task_pid(current));
		it->cred = get_current_cred();
	}
	error = request_send(file, it, head, at);
	if (head != stack)
		kfree(head);
	if (!error)
		return 0;
failed:
	request_free(it);
	return error;
}

static int usb_discard(struct usb_file *file, void __user *urb)
{
	struct usb_request *it;
	u32 number = 0;

	scoped_guard(spinlock_irqsave, &file->requests) {
		list_for_each_entry(it, &file->going, list) {
			if (it->is_urb && it->urb == urb)
				number = it->number;
		}
	}
	if (!number)
		return -EINVAL;
	request_cancel(file, number);
	return 0;
}

static struct usb_request *file_next_done(struct usb_file *file)
{
	struct usb_request *it;

	guard(spinlock_irqsave)(&file->requests);
	it = list_first_entry_or_null(&file->done, struct usb_request, list);
	if (it)
		list_del_init(&it->list);
	return it;
}

static int request_reap(struct usb_request *it, void __user *argument)
{
	struct usbdevfs_urb __user *urb = it->urb;
	u32 at, count = it->packets_count ? it->length : it->actual;
	int error = -EFAULT;

	if (it->in && count && copy_to_user(it->buffer, it->data, count))
		goto out;
	if (put_user(it->status, &urb->status) || put_user(it->actual, &urb->actual_length) ||
	    put_user(it->packets_failed, &urb->error_count))
		goto out;
	for (at = 0; at < it->packets_count; at++)
		if (put_user(it->packets[at].actual_length, &urb->iso_frame_desc[at].actual_length) ||
		    put_user(it->packets[at].status, &urb->iso_frame_desc[at].status))
			goto out;
	error = put_user((void __user *)urb, (void __user * __user *)argument);
out:
	request_free(it);
	return error;
}

static int usb_reap(struct usb_file *file, void __user *argument)
{
	struct usb_request *it = NULL;
	int error = wait_event_interruptible(file->changed,
					     (it = file_next_done(file)) || file_is_over(file));

	if (it)
		return request_reap(it, argument);
	return error ? -EINTR : -ENODEV;
}

static int usb_reap_now(struct usb_file *file, void __user *argument)
{
	struct usb_request *it = file_next_done(file);

	if (it)
		return request_reap(it, argument);
	return file_is_over(file) ? -ENODEV : -EAGAIN;
}

static int usb_claim(struct usb_file *file, unsigned int interface)
{
	int error;

	if (interface >= 64)
		return -EINVAL;
	interface = array_index_nospec(interface, 64);
	if (file->less && (interface >= 32 || !(file->may & BIT(interface))))
		return -EACCES;
	error = file_ask(file, USB_CLAIM, interface, 0, 1);
	if (error)
		return error;
	guard(mutex)(&file->lock);
	file->claimed |= BIT_ULL(interface);
	return 0;
}

static int usb_release(struct usb_file *file, unsigned int interface)
{
	if (interface >= 64 || !(READ_ONCE(file->claimed) & BIT_ULL(interface)))
		return -EINVAL;
	scoped_guard(mutex, &file->lock)
		file->claimed &= ~BIT_ULL(interface);
	return file_ask(file, USB_RELEASE, interface, 0, 1);
}

static int usb_driver_of(struct usb_file *file, struct usbdevfs_getdriver __user *argument)
{
	static const char own[] = "usbfs";
	unsigned int interface;

	if (get_user(interface, &argument->interface))
		return -EFAULT;
	/* A driver of the host's is none of the guest's. */
	if (interface >= 64 || !(READ_ONCE(file->claimed) & BIT_ULL(interface)))
		return -ENODATA;
	return copy_to_user(argument->driver, own, sizeof(own)) ? -EFAULT : 0;
}

/* No driver of the guest's has an interface, so none is taken from it, and the host's keep theirs. */
static int usb_driver_ioctl(struct usb_file *file, void __user *argument)
{
	struct usbdevfs_ioctl asked;

	if (copy_from_user(&asked, argument, sizeof(asked)))
		return -EFAULT;
	if (file->less)
		return -EACCES;
	switch (asked.ioctl_code) {
	case USBDEVFS_DISCONNECT:
		return -ENODATA;
	case USBDEVFS_CONNECT:
		return 0;
	}
	return -ENOTTY;
}

static int usb_connection(struct usb_file *file, void __user *argument, unsigned int room)
{
	struct usbdevfs_conninfo_ex says = {
		.size = sizeof(says), .busnum = 1, .devnum = file->adapter->number,
		.speed = file->adapter->is->speed, .num_ports = 1, .ports = { file->adapter->number },
	};

	return copy_to_user(argument, &says, min_t(size_t, room, sizeof(says))) ? -EFAULT : 0;
}

static int usb_signal(struct usb_file *file, void __user *argument)
{
	struct usbdevfs_disconnectsignal asked;

	if (copy_from_user(&asked, argument, sizeof(asked)))
		return -EFAULT;
	if (asked.signr > _NSIG)
		return -EINVAL;
	guard(mutex)(&usb_files_lock);
	file->signal = asked.signr;
	file->signal_context = asked.context;
	return 0;
}

static long usb_ioctl(struct file *opened, unsigned int command, unsigned long number)
{
	struct usb_file *file = opened->private_data;
	void __user *argument = (void __user *)number;
	struct usbdevfs_connectinfo says;
	struct usbdevfs_disconnect_claim claims;
	struct usbdevfs_setinterface sets;
	unsigned int value = 0;

	if (!(opened->f_mode & FMODE_WRITE))
		return -EPERM;
	/* What is done already is reaped also once the device is gone. */
	switch (command) {
	case USBDEVFS_REAPURB:
		return usb_reap(file, argument);
	case USBDEVFS_REAPURBNDELAY:
		return usb_reap_now(file, argument);
	}
	if (file_is_over(file))
		return -ENODEV;
	switch (command) {
	case USBDEVFS_RESETEP:
	case USBDEVFS_CLEAR_HALT:
	case USBDEVFS_SETCONFIGURATION:
	case USBDEVFS_CLAIMINTERFACE:
	case USBDEVFS_RELEASEINTERFACE:
	case USBDEVFS_DROP_PRIVILEGES:
		if (get_user(value, (unsigned int __user *)argument))
			return -EFAULT;
	}
	switch (command) {
	case USBDEVFS_CONTROL:
		return usb_control(file, argument);
	case USBDEVFS_BULK:
		return usb_bulk(file, argument);
	case USBDEVFS_SUBMITURB:
		return usb_submit(file, argument);
	case USBDEVFS_DISCARDURB:
		return usb_discard(file, argument);
	case USBDEVFS_RESETEP:
	case USBDEVFS_CLEAR_HALT:
		if (value & ~(USB_ENDPOINT_DIR_MASK | USB_ENDPOINT_NUMBER_MASK))
			return -EINVAL;
		return file_ask(file, USB_CLEAR_HALT, value, 0, 1);
	case USBDEVFS_SETINTERFACE:
		if (copy_from_user(&sets, argument, sizeof(sets)))
			return -EFAULT;
		if (sets.interface >= 64 || sets.altsetting > U8_MAX)
			return -EINVAL;
		return file_ask(file, USB_ALTERNATE, sets.interface, sets.altsetting, 2);
	case USBDEVFS_SETCONFIGURATION:
		if (file->less)
			return -EACCES;
		if (value > U8_MAX)
			return -EINVAL;
		/* The one it is in, which most programs set to be sure of it. */
		if (value == file->adapter->is->configuration)
			return 0;
		return file_ask(file, USB_CONFIGURE, value, 0, 1);
	case USBDEVFS_RESET:
		return file->less ? -EACCES : file_ask(file, USB_RESET, 0, 0, 0);
	case USBDEVFS_CLAIMINTERFACE:
		return usb_claim(file, value);
	case USBDEVFS_DISCONNECT_CLAIM:
		if (copy_from_user(&claims, argument, sizeof(claims)))
			return -EFAULT;
		if (claims.flags & USBDEVFS_DISCONNECT_CLAIM_IF_DRIVER)
			return -EBUSY;
		return usb_claim(file, claims.interface);
	case USBDEVFS_RELEASEINTERFACE:
		return usb_release(file, value);
	case USBDEVFS_GETDRIVER:
		return usb_driver_of(file, argument);
	case USBDEVFS_IOCTL:
		return usb_driver_ioctl(file, argument);
	case USBDEVFS_CONNECTINFO:
		memset(&says, 0, sizeof(says));
		says.devnum = file->adapter->number;
		says.slow = file->adapter->is->speed == USB_SPEED_LOW;
		return copy_to_user(argument, &says, sizeof(says)) ? -EFAULT : 0;
	case USBDEVFS_DISCSIGNAL:
		return usb_signal(file, argument);
	case USBDEVFS_GET_CAPABILITIES:
		return put_user((u32)USB_CAPABILITIES, (u32 __user *)argument);
	case USBDEVFS_GET_SPEED:
		return file->adapter->is->speed;
	case USBDEVFS_DROP_PRIVILEGES:
		/* Rights that were given up do not come back. */
		if (file->less && value & ~file->may)
			return -EACCES;
		file->may = value;
		file->less = true;
		return 0;
	case USBDEVFS_FORBID_SUSPEND:
	case USBDEVFS_ALLOW_SUSPEND:
	case USBDEVFS_WAIT_FOR_RESUME:
		/* When a device sleeps is the host's to say. */
		return 0;
	}
	if (_IOC_TYPE(command) == 'U' && _IOC_NR(command) == _IOC_NR(USBDEVFS_CONNINFO_EX(0)) &&
	    _IOC_DIR(command) == _IOC_READ)
		return usb_connection(file, argument, _IOC_SIZE(command));
	return -ENOTTY;
}

static ssize_t usb_read(struct file *opened, char __user *to, size_t length, loff_t *at)
{
	struct usb_file *file = opened->private_data;
	const struct usb_described *is = file->adapter->is;

	if (READ_ONCE(file->adapter->gone))
		return -ENODEV;
	return simple_read_from_buffer(to, length, at, is->descriptors, is->length);
}

static loff_t usb_seek(struct file *opened, loff_t to, int whence)
{
	struct usb_file *file = opened->private_data;

	return no_seek_end_llseek_size(opened, to, whence, file->adapter->is->length);
}

static __poll_t usb_poll(struct file *opened, poll_table *table)
{
	struct usb_file *file = opened->private_data;
	__poll_t says = 0;

	poll_wait(opened, &file->changed, table);
	scoped_guard(spinlock_irqsave, &file->requests) {
		if (opened->f_mode & FMODE_WRITE && !list_empty(&file->done))
			says |= EPOLLOUT | EPOLLWRNORM;
	}
	if (file_is_over(file))
		says |= EPOLLHUP | EPOLLERR;
	return says;
}

static int usb_open(struct inode *inode, struct file *opened)
{
	struct usb_file *file;

	file = kzalloc(sizeof(*file), GFP_KERNEL_ACCOUNT);
	if (!file)
		return -ENOMEM;
	file->adapter = usb_adapter_by_number(iminor(inode) + 1);
	if (!file->adapter) {
		kfree(file);
		return -ENODEV;
	}
	mutex_init(&file->lock);
	spin_lock_init(&file->requests);
	INIT_LIST_HEAD(&file->going);
	INIT_LIST_HEAD(&file->done);
	init_waitqueue_head(&file->changed);
	program_link_init(&file->link, file_take, file_over);
	file->pid = get_pid(task_pid(current));
	file->cred = get_current_cred();
	opened->private_data = file;
	scoped_guard(mutex, &usb_files_lock)
		list_add(&file->all, &usb_files);
	return 0;
}

/* The host's program finds the connection's end, takes back what is on its way and lets go of the device. */
static int usb_close(struct inode *inode, struct file *opened)
{
	struct usb_file *file = opened->private_data;
	struct usb_request *it, *next;

	scoped_guard(mutex, &usb_files_lock)
		list_del(&file->all);
	if (file->connected) {
		program_link_leave(&file->link);
		program_link_free(&file->link);
	}
	list_splice_init(&file->done, &file->going);
	list_for_each_entry_safe(it, next, &file->going, list)
		request_free(it);
	put_pid(file->pid);
	put_cred(file->cred);
	put_device(&file->adapter->dev);
	kfree(file);
	return 0;
}

static const struct file_operations usb_ops = {
	.owner		= THIS_MODULE,
	.open		= usb_open,
	.release	= usb_close,
	.read		= usb_read,
	.llseek		= usb_seek,
	.poll		= usb_poll,
	.unlocked_ioctl	= usb_ioctl,
};

/* --- The devices there are --- */

/* A device as the host says it, whose descriptors and texts are in the message. */
struct usb_said {
	u64 key;
	struct usb_described is;
};

/* The device at `*at`, which moves behind it. */
static bool take_said(const u8 **at, const u8 *end, struct usb_said *said)
{
	const u8 *here = *at;

	if (end - here < 18)
		return false;
	said->is.id = get_unaligned_le32(here);
	said->key = get_unaligned_le64(here + 4);
	said->is.speed = here[12];
	said->is.configuration = here[13];
	said->is.length = get_unaligned_le32(here + 14);
	here += 18;
	if (said->is.length < USB_DT_DEVICE_SIZE || end - here < said->is.length)
		return false;
	said->is.descriptors = here;
	here += said->is.length;
	if (end - here < 4)
		return false;
	said->is.texts_length = get_unaligned_le32(here);
	here += 4;
	if (end - here < said->is.texts_length)
		return false;
	said->is.texts = here;
	*at = here + said->is.texts_length;
	return true;
}

/* What `said` says, kept in one piece. */
static struct usb_described *keep_said(const struct usb_said *said)
{
	const struct usb_described *is = &said->is;
	struct usb_described *it = kvmalloc(sizeof(*it) + is->length + is->texts_length, GFP_KERNEL);
	u8 *bytes = (u8 *)(it + 1);

	if (!it)
		return NULL;
	*it = *is;
	it->descriptors = memcpy(bytes, is->descriptors, is->length);
	it->texts = memcpy(bytes + is->length, is->texts, is->texts_length);
	return it;
}

/* The devices of the host's list, by its numbers. Only the work of its connection uses them. */
struct usb_listed {
	struct list_head all;
	u32 id;
	struct usb_adapter *adapter;
};
static LIST_HEAD(usb_listed);

static bool is_said(const u8 *at, const u8 *end, u32 id)
{
	struct usb_said said;

	while (at < end && take_said(&at, end, &said))
		if (said.is.id == id)
			return true;
	return false;
}

static void listed_remove(struct usb_listed *it)
{
	struct usb_file *file;

	list_del(&it->all);
	usb_adapter_hide(it->adapter);
	/* Who has its file hears of it. usb_open() finds the device no more. */
	scoped_guard(mutex, &usb_files_lock) {
		list_for_each_entry(file, &usb_files, all) {
			if (file->adapter != it->adapter)
				continue;
			wake_up_all(&file->changed);
			if (file->signal)
				kill_pid_usb_asyncio(file->signal, EPIPE,
						     (sigval_t){ .sival_ptr = file->signal_context },
						     file->pid, file->cred);
		}
	}
	put_device(&it->adapter->dev);
	kfree(it);
}

static int listed_add(const struct usb_said *said)
{
	struct usb_described *is = keep_said(said);
	struct usb_listed *it = kzalloc(sizeof(*it), GFP_KERNEL);

	if (!is || !it) {
		kvfree(is);
		kfree(it);
		return -ENOMEM;
	}
	it->id = said->is.id;
	it->adapter = usb_adapter_show(said->key, is);
	if (IS_ERR(it->adapter)) {
		int error = PTR_ERR(it->adapter);

		kfree(it);
		return error;
	}
	get_device(&it->adapter->dev);
	list_add(&it->all, &usb_listed);
	return 0;
}

static void devices_take(struct program_link *link, const u8 *message, u32 length)
{
	const u8 *at = message + 1, *end = message + length;
	struct usb_listed *it, *next;
	struct usb_said said;
	bool came = false;

	if (message[0] != USB_DEVICES)
		return;
	list_for_each_entry_safe(it, next, &usb_listed, all)
		if (!is_said(at, end, it->id))
			listed_remove(it);
	while (at < end && take_said(&at, end, &said)) {
		bool known = false;
		int error;

		list_for_each_entry(it, &usb_listed, all)
			known |= it->id == said.is.id;
		error = known ? 0 : listed_add(&said);
		came |= !known && !error;
		if (error)
			pr_warn("hosted: a device of the host's on USB has no file: %d\n", error);
	}
	if (came)
		hosted_serial_adapters_came();
}

static void devices_over(struct program_link *link)
{
	struct usb_listed *it, *next;

	list_for_each_entry_safe(it, next, &usb_listed, all)
		listed_remove(it);
}

static struct program_link usb_follows;

static void usb_follow(struct work_struct *work)
{
	const u8 first[] = { USB_FOLLOW };
	int error = program_link_open(&usb_follows, HOSTED_USB_LINK, USB_LIST, first, sizeof(first));

	if (error)
		pr_warn("hosted: the host's devices on USB are not known: %d\n", error);
	else
		program_link_listen(&usb_follows);
}
static DECLARE_WORK(usb_following, usb_follow);

static struct cdev usb_cdev;

static int __init usb_init(void)
{
	const dev_t first = MKDEV(USB_FILES_MAJOR, 0);
	int error;

	/* A host without such a program has none for the guest. */
	if (!program_link_is_there(HOSTED_USB_LINK))
		return 0;
	error = register_chrdev_region(first, USB_FILES_MOST, "usb_device");
	if (error)
		return error;
	cdev_init(&usb_cdev, &usb_ops);
	error = cdev_add(&usb_cdev, first, USB_FILES_MOST);
	if (error) {
		unregister_chrdev_region(first, USB_FILES_MOST);
		return error;
	}
	program_link_init(&usb_follows, devices_take, devices_over);
	/* The host answers in its own time, and the start does not wait for it. */
	schedule_work(&usb_following);
	return 0;
}
device_initcall(usb_init);

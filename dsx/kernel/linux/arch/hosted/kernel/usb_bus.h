/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_KERNEL_USB_BUS_H
#define _HOSTED_KERNEL_USB_BUS_H

/*
 * What sysfs says of the host's devices on USB (usb_bus.c): a device on the bus "usb" for each, and one for each of
 * its interfaces, as the kernel's own USB has them. The device files (usb.c) and the serial ports (serial.c)
 * share them, since an adapter with a serial port may have interfaces beside it that no driver has.
 */

#include <linux/device.h>
#include <linux/types.h>
#include <linux/usb/ch9.h>

/* The number Linux has for these files, and how many there are on a bus. */
#define USB_FILES_MAJOR		189
#define USB_FILES_MOST		128

/* What the host read of a device before anybody opened it. */
struct usb_described {
	u32 id;			/* the host's number for it */
	u8 speed;		/* enum usb_device_speed */
	u8 configuration;	/* which one it is in */
	u32 length;		/* of the descriptors: the device's, then each configuration's whole */
	const u8 *descriptors;
	u32 texts_length;	/* of the texts: index, u16 language, length, the descriptor itself */
	const u8 *texts;
};

struct usb_adapter {
	struct device dev;
	struct list_head all;
	u64 key;
	int number;
	unsigned int users;	/* under the list's lock */
	u16 vendor;
	u16 product;
	char *name;
	char *serial;
	char *maker;
	struct usb_described *is;	/* set before the device is shown, and there as long as it */
	bool gone;			/* the host has it no more */
};

struct usb_interface_shown;

/*
 * The device of the host's that goes by `key`, made when it is not there. Each call has one of
 * usb_adapter_put(). Where the host has a list of its devices (usb.c) one that is not in it yet is
 * -EPROBE_DEFER, for hosted_serial_adapters_came() to say when it is.
 */
struct usb_adapter *usb_adapter_get(u64 key, u16 vendor, u16 product, const u8 *name, u8 name_length,
				    const u8 *serial, u8 serial_length);
void usb_adapter_put(struct usb_adapter *adapter);

/* Its interface `number`, which is made with that class when it is not there. */
struct usb_interface_shown *usb_interface_get(struct usb_adapter *adapter, u8 number, u8 class);
void usb_interface_put(struct usb_interface_shown *shown);
/* Has sysfs say that it is called so, where the host's user knows it by that name. */
void usb_interface_call(struct usb_interface_shown *shown, const u8 *name, u8 length);
struct device *usb_interface_device(struct usb_interface_shown *shown);

/* Shows a device of the host's list, with its interfaces. It takes `is`, also when it fails. */
struct usb_adapter *usb_adapter_show(u64 key, struct usb_described *is);
/* The host has it no more. */
void usb_adapter_hide(struct usb_adapter *adapter);

/* The adapter whose device file has that number, which put_device() lets go of, or NULL. */
struct usb_adapter *usb_adapter_by_number(int number);

/* The next descriptor from `*at` on, which moves behind it, or NULL. */
const struct usb_descriptor_header *usb_next_descriptor(const u8 **at, const u8 *end);
/* The text `index` in `language` as its descriptor is, or NULL. */
const u8 *usb_described_text(const struct usb_described *is, u8 index, u16 language, u8 *length);

/* serial.c: adapters came that were not there before. */
#if IS_ENABLED(CONFIG_TTY)
void hosted_serial_adapters_came(void);
#else
static inline void hosted_serial_adapters_came(void)
{
}
#endif

#endif

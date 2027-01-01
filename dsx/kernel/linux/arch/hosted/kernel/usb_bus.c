// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's devices on USB as sysfs has them (usb_bus.h). There is no bus here and no controller: the host's own
 * drivers have the devices, and what is shown is what the host says of them.
 */

#include <linux/idr.h>
#include <linux/init.h>
#include <linux/list.h>
#include <linux/mutex.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/unaligned.h>

#include "../net/link.h"
#include "program_link.h"
#include "usb_bus.h"

/* Guards the list of the adapters and their interfaces, and who uses each. */
static DEFINE_MUTEX(usb_lock);
static LIST_HEAD(usb_adapters);
static DEFINE_IDA(usb_numbers);
/* What the adapters are below, so that a policy of the guest's names them all by one folder. */
static struct device *usb_root;
/* Whether the host has a list of them (usb.c). */
static bool usb_is_listed;

const struct usb_descriptor_header *usb_next_descriptor(const u8 **at, const u8 *end)
{
	const struct usb_descriptor_header *it = (const void *)*at;

	if (end - *at < (ptrdiff_t)sizeof(*it) || it->bLength < sizeof(*it) || it->bLength > end - *at)
		return NULL;
	*at += it->bLength;
	return it;
}

const u8 *usb_described_text(const struct usb_described *is, u8 index, u16 language, u8 *length)
{
	const u8 *at = is->texts, *end = at + is->texts_length;

	while (end - at >= 4 && end - at - 4 >= at[3]) {
		if (at[0] == index && get_unaligned_le16(at + 1) == language) {
			*length = at[3];
			return at + 4;
		}
		at += 4 + at[3];
	}
	return NULL;
}

/* --- A device --- */

static struct usb_adapter *adapter_of(const struct device *dev)
{
	return container_of(dev, struct usb_adapter, dev);
}

static const struct usb_device_descriptor *device_of(const struct usb_adapter *it)
{
	return it->is ? (const void *)it->is->descriptors : NULL;
}

/* The configuration the device is in, or NULL. */
static const struct usb_config_descriptor *configuration_of(const struct usb_adapter *it)
{
	const struct usb_descriptor_header *next;
	const u8 *at, *end;

	if (!it->is)
		return NULL;
	at = it->is->descriptors;
	end = at + it->is->length;
	while ((next = usb_next_descriptor(&at, end))) {
		const struct usb_config_descriptor *one = (const void *)next;

		if (next->bDescriptorType == USB_DT_CONFIG && next->bLength >= USB_DT_CONFIG_SIZE &&
		    one->bConfigurationValue == it->is->configuration)
			return one;
	}
	return NULL;
}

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

static ssize_t devpath_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%d\n", adapter_of(dev)->number);
}
static DEVICE_ATTR_RO(devpath);

static ssize_t maxchild_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "0\n");
}
static DEVICE_ATTR_RO(maxchild);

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

static ssize_t manufacturer_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%s\n", adapter_of(dev)->maker);
}
static DEVICE_ATTR_RO(manufacturer);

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
	&dev_attr_busnum.attr, &dev_attr_devnum.attr, &dev_attr_devpath.attr, &dev_attr_maxchild.attr,
	&dev_attr_idVendor.attr, &dev_attr_idProduct.attr, &dev_attr_manufacturer.attr,
	&dev_attr_product.attr, &dev_attr_serial.attr, NULL,
};

/* Only what the host says. */
static umode_t adapter_visible(struct kobject *kobj, struct attribute *attr, int at)
{
	struct usb_adapter *it = adapter_of(kobj_to_dev(kobj));

	if (attr == &dev_attr_manufacturer.attr && !it->maker)
		return 0;
	if (attr == &dev_attr_product.attr && !it->name)
		return 0;
	if (attr == &dev_attr_serial.attr && !it->serial)
		return 0;
	return attr->mode;
}

static const struct attribute_group adapter_group = {
	.attrs		= adapter_attrs,
	.is_visible	= adapter_visible,
};

/* What the descriptors say. */
static ssize_t speed_show(struct device *dev, struct device_attribute *attr, char *text)
{
	static const char *const speeds[] = {
		[USB_SPEED_LOW] = "1.5", [USB_SPEED_FULL] = "12", [USB_SPEED_HIGH] = "480",
		[USB_SPEED_WIRELESS] = "480", [USB_SPEED_SUPER] = "5000", [USB_SPEED_SUPER_PLUS] = "10000",
	};
	u8 speed = adapter_of(dev)->is->speed;

	return sysfs_emit(text, "%s\n", speed < ARRAY_SIZE(speeds) && speeds[speed] ? speeds[speed] : "unknown");
}
static DEVICE_ATTR_RO(speed);

static ssize_t version_show(struct device *dev, struct device_attribute *attr, char *text)
{
	u16 version = le16_to_cpu(device_of(adapter_of(dev))->bcdUSB);

	return sysfs_emit(text, "%2x.%02x\n", version >> 8, version & 0xff);
}
static DEVICE_ATTR_RO(version);

static ssize_t bcdDevice_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%04x\n", le16_to_cpu(device_of(adapter_of(dev))->bcdDevice));
}
static DEVICE_ATTR_RO(bcdDevice);

#define DEVICE_FIELD(field, format)							\
static ssize_t field##_show(struct device *dev, struct device_attribute *attr, char *text)	\
{											\
	return sysfs_emit(text, format, device_of(adapter_of(dev))->field);		\
}											\
static DEVICE_ATTR_RO(field)

DEVICE_FIELD(bDeviceClass, "%02x\n");
DEVICE_FIELD(bDeviceSubClass, "%02x\n");
DEVICE_FIELD(bDeviceProtocol, "%02x\n");
DEVICE_FIELD(bMaxPacketSize0, "%d\n");
DEVICE_FIELD(bNumConfigurations, "%d\n");

static ssize_t bConfigurationValue_show(struct device *dev, struct device_attribute *attr, char *text)
{
	return sysfs_emit(text, "%u\n", adapter_of(dev)->is->configuration);
}
static DEVICE_ATTR_RO(bConfigurationValue);

static ssize_t bNumInterfaces_show(struct device *dev, struct device_attribute *attr, char *text)
{
	const struct usb_config_descriptor *it = configuration_of(adapter_of(dev));

	return it ? sysfs_emit(text, "%2d\n", it->bNumInterfaces) : 0;
}
static DEVICE_ATTR_RO(bNumInterfaces);

static ssize_t descriptors_read(struct file *file, struct kobject *kobj, const struct bin_attribute *attr,
				char *to, loff_t from, size_t length)
{
	const struct usb_described *is = adapter_of(kobj_to_dev(kobj))->is;

	return memory_read_from_buffer(to, length, &from, is->descriptors, is->length);
}
static const BIN_ATTR_RO(descriptors, 0);

static struct attribute *described_attrs[] = {
	&dev_attr_speed.attr, &dev_attr_version.attr, &dev_attr_bcdDevice.attr,
	&dev_attr_bDeviceClass.attr, &dev_attr_bDeviceSubClass.attr, &dev_attr_bDeviceProtocol.attr,
	&dev_attr_bMaxPacketSize0.attr, &dev_attr_bNumConfigurations.attr,
	&dev_attr_bConfigurationValue.attr, &dev_attr_bNumInterfaces.attr, NULL,
};

static const struct bin_attribute *const described_files[] = { &bin_attr_descriptors, NULL };

static umode_t described_visible(struct kobject *kobj, struct attribute *attr, int at)
{
	return adapter_of(kobj_to_dev(kobj))->is ? attr->mode : 0;
}

static umode_t described_file_visible(struct kobject *kobj, const struct bin_attribute *attr, int at)
{
	return adapter_of(kobj_to_dev(kobj))->is ? attr->attr.mode : 0;
}

static const struct attribute_group described_group = {
	.attrs		= described_attrs,
	.bin_attrs	= described_files,
	.is_visible	= described_visible,
	.is_bin_visible	= described_file_visible,
};

static const struct attribute_group *adapter_groups[] = { &adapter_group, &described_group, NULL };

static int adapter_uevent(const struct device *dev, struct kobj_uevent_env *env)
{
	const struct usb_adapter *it = container_of_const(dev, struct usb_adapter, dev);
	const struct usb_device_descriptor *said = device_of(it);

	return add_uevent_var(env, "PRODUCT=%x/%x/%x", it->vendor, it->product,
			      said ? le16_to_cpu(said->bcdDevice) : 0) ?:
	       add_uevent_var(env, "TYPE=%d/%d/%d", said ? said->bDeviceClass : 0,
			      said ? said->bDeviceSubClass : 0, said ? said->bDeviceProtocol : 0) ?:
	       add_uevent_var(env, "BUSNUM=001") ?:
	       add_uevent_var(env, "DEVNUM=%03d", it->number);
}

static char *adapter_devnode(const struct device *dev, umode_t *mode, kuid_t *uid, kgid_t *gid)
{
	return kasprintf(GFP_KERNEL, "bus/usb/001/%03d", adapter_of(dev)->number);
}

static void adapter_release(struct device *dev)
{
	struct usb_adapter *it = adapter_of(dev);

	/* Its number is another device's only once no program has its file. */
	ida_free(&usb_numbers, it->number);
	kfree(it->name);
	kfree(it->serial);
	kfree(it->maker);
	kvfree(it->is);
	kfree(it);
}

static const struct device_type adapter_type = {
	.name		= "usb_device",
	.groups		= adapter_groups,
	.uevent		= adapter_uevent,
	.devnode	= adapter_devnode,
	.release	= adapter_release,
};

static const struct bus_type usb_bus = { .name = "usb" };

/* --- Its interfaces --- */

struct usb_interface_shown {
	struct device dev;
	unsigned int users;
	struct usb_interface_descriptor is;
	char *name;		/* under usb_names */
};

/* Not the list's lock, which is held while a file of sysfs goes that somebody reads. */
static DEFINE_SPINLOCK(usb_names);

static struct usb_interface_shown *interface_of(const struct device *dev)
{
	return container_of(dev, struct usb_interface_shown, dev);
}

struct device *usb_interface_device(struct usb_interface_shown *shown)
{
	return &shown->dev;
}

#define INTERFACE_FIELD(field, format)							\
static ssize_t field##_show(struct device *dev, struct device_attribute *attr, char *text)	\
{											\
	return sysfs_emit(text, format, interface_of(dev)->is.field);			\
}											\
static DEVICE_ATTR_RO(field)

INTERFACE_FIELD(bInterfaceNumber, "%02x\n");
INTERFACE_FIELD(bAlternateSetting, "%2d\n");
INTERFACE_FIELD(bNumEndpoints, "%02x\n");
INTERFACE_FIELD(bInterfaceClass, "%02x\n");
INTERFACE_FIELD(bInterfaceSubClass, "%02x\n");
INTERFACE_FIELD(bInterfaceProtocol, "%02x\n");

/* What the interface is called. The kernel's own USB has the device's own text here. */
static ssize_t interface_show(struct device *dev, struct device_attribute *attr, char *text)
{
	guard(spinlock)(&usb_names);
	return sysfs_emit(text, "%s\n", interface_of(dev)->name ?: "");
}
static DEVICE_ATTR_RO(interface);

static struct attribute *interface_attrs[] = {
	&dev_attr_interface.attr,
	&dev_attr_bInterfaceNumber.attr, &dev_attr_bAlternateSetting.attr, &dev_attr_bNumEndpoints.attr,
	&dev_attr_bInterfaceClass.attr, &dev_attr_bInterfaceSubClass.attr,
	&dev_attr_bInterfaceProtocol.attr, NULL,
};

static umode_t interface_visible(struct kobject *kobj, struct attribute *attr, int at)
{
	return attr == &dev_attr_interface.attr && !interface_of(kobj_to_dev(kobj))->name ? 0 : attr->mode;
}

static const struct attribute_group interface_group = {
	.attrs		= interface_attrs,
	.is_visible	= interface_visible,
};
__ATTRIBUTE_GROUPS(interface);

void usb_interface_call(struct usb_interface_shown *shown, const u8 *name, u8 length)
{
	char *own = length ? kstrndup(name, length, GFP_KERNEL) : NULL;

	if (!own)
		return;
	scoped_guard(spinlock, &usb_names)
		swap(own, shown->name);
	kfree(own);
	if (sysfs_update_group(&shown->dev.kobj, &interface_group))
		pr_warn("hosted: the name of a serial port of the host's is not shown\n");
}

static int interface_uevent(const struct device *dev, struct kobj_uevent_env *env)
{
	const struct usb_interface_descriptor *is = &interface_of(dev)->is;

	return add_uevent_var(env, "INTERFACE=%d/%d/%d", is->bInterfaceClass, is->bInterfaceSubClass,
			      is->bInterfaceProtocol);
}

static void interface_release(struct device *dev)
{
	kfree(interface_of(dev)->name);
	kfree(interface_of(dev));
}

static const struct device_type interface_type = {
	.name		= "usb_interface",
	.groups		= interface_groups,
	.uevent		= interface_uevent,
	.release	= interface_release,
};

static int interface_match(struct device *dev, const void *number)
{
	return dev->type == &interface_type && interface_of(dev)->is.bInterfaceNumber == *(const u8 *)number;
}

static char *text_of(const struct usb_described *is, u8 index);

static struct usb_interface_shown *interface_get(struct usb_adapter *adapter,
						 const struct usb_interface_descriptor *is)
{
	struct device *there = device_find_child(&adapter->dev, &is->bInterfaceNumber, interface_match);
	struct usb_interface_shown *it;
	const struct usb_config_descriptor *in = configuration_of(adapter);
	int error;

	lockdep_assert_held(&usb_lock);
	if (there) {
		it = interface_of(there);
		it->users++;
		put_device(there);
		return it;
	}
	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return ERR_PTR(-ENOMEM);
	it->is = *is;
	it->users = 1;
	if (adapter->is)
		it->name = text_of(adapter->is, is->iInterface);
	device_initialize(&it->dev);
	it->dev.bus = &usb_bus;
	it->dev.type = &interface_type;
	it->dev.parent = &adapter->dev;
	error = dev_set_name(&it->dev, "%s:%u.%u", dev_name(&adapter->dev), in ? in->bConfigurationValue : 1,
			     is->bInterfaceNumber);
	error = error ?: device_add(&it->dev);
	if (error) {
		put_device(&it->dev);
		return ERR_PTR(error);
	}
	return it;
}

struct usb_interface_shown *usb_interface_get(struct usb_adapter *adapter, u8 number, u8 class)
{
	const struct usb_interface_descriptor is = {
		.bInterfaceNumber = number, .bInterfaceClass = class,
	};

	guard(mutex)(&usb_lock);
	return interface_get(adapter, &is);
}

static void interface_put(struct usb_interface_shown *shown)
{
	if (!--shown->users)
		device_unregister(&shown->dev);
}

void usb_interface_put(struct usb_interface_shown *shown)
{
	guard(mutex)(&usb_lock);
	interface_put(shown);
}

/* --- The devices there are --- */

static struct usb_adapter *adapter_by_key(u64 key)
{
	struct usb_adapter *it;

	list_for_each_entry(it, &usb_adapters, all)
		if (it->key == key && !it->gone)
			return it;
	return NULL;
}

static struct usb_adapter *adapter_make(u64 key)
{
	struct usb_adapter *it;
	int number;

	if (!usb_root) {
		struct device *root = root_device_register("host-usb");

		if (IS_ERR(root))
			return ERR_CAST(root);
		usb_root = root;
	}
	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return ERR_PTR(-ENOMEM);
	/* 1 is a bus's own hub, which is none of the host's devices. */
	number = ida_alloc_range(&usb_numbers, 2, USB_FILES_MOST - 1, GFP_KERNEL);
	if (number < 0) {
		kfree(it);
		return ERR_PTR(number);
	}
	it->number = number;
	it->key = key;
	it->users = 1;
	device_initialize(&it->dev);
	it->dev.bus = &usb_bus;
	it->dev.type = &adapter_type;
	it->dev.parent = usb_root;
	return it;
}

/* Shows what adapter_make() made and somebody filled in. An error lets go of it. */
static int adapter_add(struct usb_adapter *it)
{
	int error = dev_set_name(&it->dev, "1-%d", it->number);

	/* Who hears of it finds it. */
	list_add(&it->all, &usb_adapters);
	error = error ?: device_add(&it->dev);
	if (error) {
		list_del(&it->all);
		put_device(&it->dev);
	}
	return error;
}

struct usb_adapter *usb_adapter_get(u64 key, u16 vendor, u16 product, const u8 *name, u8 name_length,
				    const u8 *serial, u8 serial_length)
{
	struct usb_adapter *it;
	int error = 0;

	guard(mutex)(&usb_lock);
	it = adapter_by_key(key);
	if (it) {
		it->users++;
		return it;
	}
	if (usb_is_listed)
		return ERR_PTR(-EPROBE_DEFER);
	it = adapter_make(key);
	if (IS_ERR(it))
		return it;
	it->vendor = vendor;
	it->product = product;
	if (name_length && !(it->name = kstrndup(name, name_length, GFP_KERNEL)))
		error = -ENOMEM;
	if (serial_length && !(it->serial = kstrndup(serial, serial_length, GFP_KERNEL)))
		error = -ENOMEM;
	if (error)
		put_device(&it->dev);
	else
		error = adapter_add(it);
	return error ? ERR_PTR(error) : it;
}

static void adapter_put(struct usb_adapter *it)
{
	if (--it->users)
		return;
	list_del(&it->all);
	device_unregister(&it->dev);
}

void usb_adapter_put(struct usb_adapter *it)
{
	guard(mutex)(&usb_lock);
	adapter_put(it);
}

/* Writes the letter that `said` begins with, which is UTF-16. A letter of two parts moves `*at` on by one. */
static int utf8_of(const u8 *said, u32 length, u32 *at, char *to)
{
	u32 letter = get_unaligned_le16(said);

	if (letter < 0x80) {
		/* A line's end would be another line of the file. */
		to[0] = letter < ' ' ? '?' : letter;
		return 1;
	}
	if (letter < 0x800) {
		to[0] = 0xc0 | letter >> 6;
		to[1] = 0x80 | (letter & 0x3f);
		return 2;
	}
	if ((letter & 0xfc00) == 0xd800 && length >= 4 && (get_unaligned_le16(said + 2) & 0xfc00) == 0xdc00) {
		letter = 0x10000 + ((letter & 0x3ff) << 10) + (get_unaligned_le16(said + 2) & 0x3ff);
		to[0] = 0xf0 | letter >> 18;
		to[1] = 0x80 | (letter >> 12 & 0x3f);
		to[2] = 0x80 | (letter >> 6 & 0x3f);
		to[3] = 0x80 | (letter & 0x3f);
		*at += 2;
		return 4;
	}
	to[0] = 0xe0 | letter >> 12;
	to[1] = 0x80 | (letter >> 6 & 0x3f);
	to[2] = 0x80 | (letter & 0x3f);
	return 3;
}

/* The text `index` of a device as sysfs says it, or NULL for one that it has not. */
static char *text_of(const struct usb_described *is, u8 index)
{
	const u8 *languages, *said;
	u8 length;
	u32 at, got = 0;
	char *text;

	if (!index)
		return NULL;
	languages = usb_described_text(is, 0, 0, &length);
	if (!languages || length < 4)
		return NULL;
	said = usb_described_text(is, index, get_unaligned_le16(languages + 2), &length);
	if (!said || length <= 2)
		return NULL;
	text = kmalloc(3 * (length / 2), GFP_KERNEL);
	if (!text)
		return NULL;
	for (at = 2; at + 1 < length; at += 2)
		got += utf8_of(&said[at], length - at, &at, text + got);
	text[got] = 0;
	return text;
}

/* Calls `each` with every interface that the adapter's configuration has, in its first setting. */
static void interfaces_each(struct usb_adapter *it,
			    void (*each)(struct usb_adapter *it, const struct usb_interface_descriptor *is))
{
	const struct usb_config_descriptor *in = configuration_of(it);
	const struct usb_descriptor_header *next;
	const u8 *at, *end;

	if (!in)
		return;
	at = (const u8 *)in;
	end = min(at + le16_to_cpu(in->wTotalLength), it->is->descriptors + it->is->length);
	while ((next = usb_next_descriptor(&at, end))) {
		const struct usb_interface_descriptor *is = (const void *)next;

		if (next->bDescriptorType == USB_DT_INTERFACE && next->bLength >= USB_DT_INTERFACE_SIZE &&
		    !is->bAlternateSetting)
			each(it, is);
	}
}

static void interface_add(struct usb_adapter *it, const struct usb_interface_descriptor *is)
{
	struct usb_interface_shown *shown = interface_get(it, is);

	if (IS_ERR(shown))
		pr_warn("hosted: interface %u of a device on USB is not shown: %ld\n", is->bInterfaceNumber,
			PTR_ERR(shown));
}

static void interface_hide(struct usb_adapter *it, const struct usb_interface_descriptor *is)
{
	struct device *there = device_find_child(&it->dev, &is->bInterfaceNumber, interface_match);

	if (!there)
		return;
	interface_put(interface_of(there));
	put_device(there);
}

struct usb_adapter *usb_adapter_show(u64 key, struct usb_described *is)
{
	const struct usb_device_descriptor *said = (const void *)is->descriptors;
	struct usb_adapter *it;
	int error;

	guard(mutex)(&usb_lock);
	it = adapter_make(key);
	if (IS_ERR(it)) {
		kvfree(is);
		return it;
	}
	it->is = is;
	it->vendor = le16_to_cpu(said->idVendor);
	it->product = le16_to_cpu(said->idProduct);
	it->maker = text_of(is, said->iManufacturer);
	it->name = text_of(is, said->iProduct);
	it->serial = text_of(is, said->iSerialNumber);
	it->dev.devt = MKDEV(USB_FILES_MAJOR, it->number - 1);
	error = adapter_add(it);
	if (error)
		return ERR_PTR(error);
	interfaces_each(it, interface_add);
	return it;
}

void usb_adapter_hide(struct usb_adapter *it)
{
	guard(mutex)(&usb_lock);
	it->gone = true;
	interfaces_each(it, interface_hide);
	adapter_put(it);
}

struct usb_adapter *usb_adapter_by_number(int number)
{
	struct usb_adapter *it;

	guard(mutex)(&usb_lock);
	list_for_each_entry(it, &usb_adapters, all) {
		if (it->number == number && it->is && !it->gone) {
			get_device(&it->dev);
			return it;
		}
	}
	return NULL;
}

static int __init usb_bus_init(void)
{
	usb_is_listed = program_link_is_there(HOSTED_USB_LINK);
	if (!usb_is_listed && !program_link_is_there(HOSTED_SERIAL_LINK))
		return 0;
	return bus_register(&usb_bus);
}
subsys_initcall(usb_bus_init);

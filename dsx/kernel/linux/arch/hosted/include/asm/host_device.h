/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HOST_DEVICE_H
#define _ASM_HOSTED_HOST_DEVICE_H

/*
 * A file of a device of the host's that a guest process has: the parts of kernel/device.c that
 * the nodes of one driver use beside it.
 */

struct file;
struct file_operations;
struct inode;
struct poll_table_struct;
struct vm_area_struct;

struct hosted_object;

/*
 * Opens the host's node `number` as `file`, a file of a node of this kernel's, and lets go of it.
 * What the file holds is that object.
 */
int hosted_device_open(struct file *file, unsigned long number);
int hosted_device_release(struct inode *inode, struct file *file);
__poll_t hosted_device_poll(struct file *file, struct poll_table_struct *wait);
int hosted_device_mmap(struct file *file, struct vm_area_struct *vma);
/* The host's number for the object `file` holds. */
unsigned long hosted_device_object(struct file *file);
/* The file at descriptor `fd` when it is an object a host's device shared, held; or NULL. */
struct file *hosted_shared_file(int fd);
/*
 * The object `number` of the host's, as a file of its own at a new descriptor, which is written
 * at `to` too. The descriptor, or a negative error number: the object is gone then.
 */
int hosted_shared_descriptor(unsigned long number, int flags, int __user *to);

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_KERNEL_PROGRAM_H
#define _HOSTED_KERNEL_PROGRAM_H

#include <linux/refcount.h>

/* The longest name, in bytes: that of any file. */
#define HOSTED_NAME_LONGEST	255

struct hosted_program_name {
	refcount_t users;
	unsigned int length;
	char text[];
};

/* What the running process writes about its next child, without the line's end. */
int hosted_program_say(const char *text);

#endif

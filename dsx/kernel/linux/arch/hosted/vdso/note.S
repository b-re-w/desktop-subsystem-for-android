/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/* The kernel's version, where a program's loader looks for it. */

#include <linux/build-salt.h>
#include <linux/elfnote.h>
#include <linux/version.h>

ELFNOTE_START(Linux, 0, "a")
	.long LINUX_VERSION_CODE
ELFNOTE_END

BUILD_SALT

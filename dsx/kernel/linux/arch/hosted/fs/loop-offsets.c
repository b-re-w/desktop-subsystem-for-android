// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where a loop device keeps its file, which only the kernel's own driver knows: that driver is
 * read here for the numbers alone (loop-offsets.h), and nothing of this file is in the kernel.
 */

#include <linux/kbuild.h>
#include <../drivers/block/loop.c>

void loop_offsets(void);
void loop_offsets(void)
{
	OFFSET(LOOP_FILE, loop_device, lo_backing_file);
	OFFSET(LOOP_FILE_OFFSET, loop_device, lo_offset);
	OFFSET(LOOP_STATE, loop_device, lo_state);
	OFFSET(LOOP_MUTEX, loop_device, lo_mutex);
	DEFINE(LOOP_IS_BOUND, Lo_bound);
}

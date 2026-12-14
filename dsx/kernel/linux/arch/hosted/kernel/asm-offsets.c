// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What assembly needs to know from C.
 */

#include <linux/kbuild.h>
#include <linux/thread_info.h>

int main(void)
{
	/* The size of a task's kernel stack. */
	DEFINE(HOSTED_THREAD_SIZE, THREAD_SIZE);
	return 0;
}

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_FS_LOOP_H
#define _HOSTED_FS_LOOP_H

#include <linux/kconfig.h>

struct iomap_iter;

/* What a file system in a file of the disk says of a part of its file: see loop.c. */
#if IS_ENABLED(CONFIG_BLK_DEV_LOOP) && IS_ENABLED(CONFIG_EROFS_FS) && IS_ENABLED(CONFIG_EXT4_FS)
void hosted_loop_holes(struct iomap_iter *iter);
#else
/* A kernel without loop devices, EROFS or ext4 has no such file system. */
static inline void hosted_loop_holes(struct iomap_iter *iter)
{
}
#endif

#endif

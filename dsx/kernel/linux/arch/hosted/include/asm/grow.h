/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_GROW_H
#define _ASM_HOSTED_GROW_H

#include <linux/sizes.h>

/* Memory the kernel takes up when it needs it: see mm/grow.c. */
#define HOSTED_MEMORY_FIRST	((unsigned long)SZ_1G)

unsigned long hosted_memory_first(unsigned long size, unsigned long files_end);
void hosted_memory_used(void);

/* How much more is kept free, in KiB: see mm/spare.c. */
void hosted_spare_set(int kbytes);

#endif

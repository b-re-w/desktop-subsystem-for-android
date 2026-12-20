/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_KDEBUG_H
#define _ASM_HOSTED_KDEBUG_H

#include <linux/pagemap.h>

/*
 * What the die notifiers are told of: an oops, and a debug exception of a process's code, which
 * the breakpoints of perf's events look at first (kernel/hw_breakpoint_<cpu>.c).
 */
enum die_val {
	DIE_UNUSED,
	DIE_OOPS = 1,
	DIE_DEBUG,
};

/*
 * What puts a probe into a program reads the program's instruction through the kernel's copies
 * of the file's pages. A file on a disk of the host has none: its pages are the host's own, and
 * a copy would take the place of the record of one, after which no process could have the page
 * any more. For such a file the page is read as a program reads it, into a page that is freed
 * after its use. This header is the one that the probes' code includes and nearly nothing else.
 */
struct page *hosted_read_file_page(struct address_space *mapping, pgoff_t index,
				   struct file *file);
#define read_mapping_page(mapping, index, file)	hosted_read_file_page(mapping, index, file)

#endif

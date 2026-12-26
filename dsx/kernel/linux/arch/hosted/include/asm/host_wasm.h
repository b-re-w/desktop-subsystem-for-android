/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HOST_WASM_H
#define _ASM_HOSTED_HOST_WASM_H

#include <linux/types.h>
#include <asm/setup.h>

/*
 * A function of the host's, by the name the module imports it with, and one of the kernel's, which the
 * host calls by the name it has here: wasm-ld keeps no other name of it from one link to the next.
 */
#define HOSTED_IMPORT(name)	\
	__attribute__((import_module("host"), import_name(name)))
#define HOSTED_EXPORT(name)	__attribute__((export_name(#name), used))

/*
 * What the host writes before it enters the kernel, at the address hosted_boot() gives. The host
 * makes the memory, and the module is at its start, so there is nothing to say of where it is.
 */
struct hosted_boot {
	unsigned long memory_size;
	/* The guest's first files, where they are in memory and how long they are, or 0. */
	unsigned long first_files;
	unsigned long first_files_size;
	char command_line[COMMAND_LINE_SIZE];
};

/* The host's table, made from what the host wrote and the calls it gives. */
const struct hosted_host *hosted_table(void);

#endif

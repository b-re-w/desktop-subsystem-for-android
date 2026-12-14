/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HOST_H
#define _ASM_HOSTED_HOST_H

/*
 * What the host process gives the kernel when it starts it. The kernel is x86-64 System V
 * code whatever the host is, so every call here is a System V call that the host process
 * answers.
 */
struct hosted_host {
	/* The kernel's physical memory: where it begins in the host process, and its size. */
	unsigned long memory_base;
	unsigned long memory_size;
	/* The range of addresses the kernel may map other memory in. */
	unsigned long vmalloc_start;
	unsigned long vmalloc_end;
	/* The kernel's command line. */
	const char *command_line;
	/* Write text where the host process shows the kernel's messages. */
	void (*print)(const char *text, unsigned long length);
	/* End the kernel, and the host process with it. */
	void (*halt)(int code);
};

extern const struct hosted_host *hosted_host;

/*
 * Stop the kernel at a part of the architecture that is not written yet, and say which. A
 * part that is missing never returns as if it had worked.
 */
void hosted_not_yet(const char *what) __attribute__((noreturn));

#endif

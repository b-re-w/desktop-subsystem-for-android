/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SWITCH_TO_ARM64_H
#define _ASM_HOSTED_SWITCH_TO_ARM64_H

/*
 * What a task that is not running has on top of its kernel stack: the registers an AAPCS64
 * function keeps for its caller (x19 to x28 and the frame pointer, x29), and the link register,
 * where to go on. hosted_switch_stack() (switch_arm64.S) stores and loads exactly this, lowest
 * address first.
 */
struct hosted_switch_frame {
	unsigned long x19;
	unsigned long x20;
	unsigned long x21;
	unsigned long x22;
	unsigned long x23;
	unsigned long x24;
	unsigned long x25;
	unsigned long x26;
	unsigned long x27;
	unsigned long x28;
	unsigned long fp;
	unsigned long lr;
};

/*
 * A new kernel thread begins at hosted_thread_start with its function in x19, the argument in
 * x20.
 */
#define hosted_frame_kernel(frame, fn, arg)				\
do {									\
	(frame)->x19 = (unsigned long)(fn);				\
	(frame)->x20 = (unsigned long)(arg);				\
	(frame)->lr = (unsigned long)hosted_thread_start;		\
} while (0)

#define hosted_frame_fork(frame)	((frame)->lr = (unsigned long)hosted_fork_start)

/* Where a frame goes on, and the frame record of the function that switched (stacktrace.c). */
#define hosted_frame_lr		lr
#define hosted_frame_fp		fp

#endif

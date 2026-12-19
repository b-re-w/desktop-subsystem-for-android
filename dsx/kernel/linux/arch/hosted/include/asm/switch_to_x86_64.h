/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SWITCH_TO_X86_64_H
#define _ASM_HOSTED_SWITCH_TO_X86_64_H

/*
 * What a task that is not running has on top of its kernel stack: the registers a System V
 * function keeps for its caller, and where to go on. hosted_switch_stack() (switch_x86_64.S)
 * pushes and pops exactly this, lowest address first.
 */
struct hosted_switch_frame {
	unsigned long r15;
	unsigned long r14;
	unsigned long r13;
	unsigned long r12;
	unsigned long bx;
	unsigned long bp;
	unsigned long ip;
};

/*
 * A new kernel thread begins at hosted_thread_start with its function in r12, the argument in
 * r13.
 */
#define hosted_frame_kernel(frame, fn, arg)				\
do {									\
	(frame)->r12 = (unsigned long)(fn);				\
	(frame)->r13 = (unsigned long)(arg);				\
	(frame)->ip = (unsigned long)hosted_thread_start;		\
} while (0)

#define hosted_frame_fork(frame)	((frame)->ip = (unsigned long)hosted_fork_start)

/* Where a frame goes on, and the frame record of the function that switched (stacktrace.c). */
#define hosted_frame_lr		ip
#define hosted_frame_fp		bp

#endif

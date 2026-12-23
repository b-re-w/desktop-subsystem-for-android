/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SWITCH_TO_WASM_H
#define _ASM_HOSTED_SWITCH_TO_WASM_H

/*
 * What a new task has on top of its kernel stack: the function it begins with and its argument,
 * or no function for a task that goes on into a guest process (kernel/switch_wasm.c).
 *
 * A task that was switched away from leaves nothing here. The browser keeps its WebAssembly stack
 * whole, and its registers are that stack's local values.
 */
struct hosted_switch_frame {
	int (*fn)(void *arg);
	void *arg;
};

#define hosted_frame_kernel(frame, function, argument)			\
do {									\
	(frame)->fn = (function);					\
	(frame)->arg = (argument);					\
} while (0)

#define hosted_frame_fork(frame)	((frame)->fn = NULL)

#endif

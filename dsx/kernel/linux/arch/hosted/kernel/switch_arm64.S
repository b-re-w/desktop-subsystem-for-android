/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Switching between two tasks' kernel stacks, and the first instructions of a new kernel
 * thread, on ARM64. The kernel is AAPCS64 code, so a task that is switched away from only has
 * to keep the registers a function keeps for its caller (x19 to x29) and where it goes on (the
 * link register); the rest are the compiler's to save around the call that got here. The
 * kernel's code uses no floating point or vector register.
 */

#include <linux/init.h>
#include <linux/linkage.h>
#include <generated/asm-offsets.h>
#include <asm/stack.h>

/*
 * void hosted_start(const struct hosted_host *host)
 *
 * Where the host process enters the kernel, once, on the thread that becomes the kernel's
 * first processor. The kernel's first task has a stack of its own like every task, so the
 * kernel moves to it before anything else and never uses the host thread's stack again. The
 * stack's last word names its task, as every kernel stack's does (asm/current.h). It does not
 * return: it ends through the host's halt. It is start code like the C code it calls, and goes
 * with it when the kernel frees what only its start needed.
 */
	__INIT
SYM_FUNC_START(hosted_start)
	adrp	x9, init_stack
	add	x9, x9, :lo12:init_stack
	mov	x10, #(HOSTED_THREAD_SIZE - HOSTED_STACK_WORDS * 8)
	add	x9, x9, x10
	mov	sp, x9
	adrp	x10, init_task
	add	x10, x10, :lo12:init_task
	str	x10, [x9, #(HOSTED_STACK_WORDS - HOSTED_STACK_TASK) * 8]
	str	xzr, [x9, #(HOSTED_STACK_WORDS - HOSTED_STACK_IRQS_ON) * 8]
	str	xzr, [x9, #(HOSTED_STACK_WORDS - HOSTED_STACK_CPU) * 8]
	/* The first frame record: nothing called it, so a walk of the stack ends here. */
	mov	x29, #0
	mov	x30, #0
	bl	hosted_begin
	brk	#0x3e8
SYM_FUNC_END(hosted_start)

	.text

/*
 * void hosted_secondary_entry(const struct hosted_host *host)
 *
 * Where the thread of a processor after the first enters the kernel. It moves at once to the
 * stack of that processor's idle task, which __cpu_up() made ready (smp.c), and does not
 * return either.
 */
SYM_FUNC_START(hosted_secondary_entry)
	adrp	x9, hosted_starting_stack
	ldr	x9, [x9, :lo12:hosted_starting_stack]
	mov	sp, x9
	mov	x29, #0
	mov	x30, #0
	bl	hosted_secondary_begin
	brk	#0x3e8
SYM_FUNC_END(hosted_secondary_entry)

/*
 * struct task_struct *hosted_switch_stack(unsigned long *keep, unsigned long take,
 *					    struct task_struct *left)
 *
 * Leaves struct hosted_switch_frame (asm/switch_to_arm64.h) on this stack, stores where it is
 * in *keep, and takes the frame at `take`. It returns on the other stack, to where that frame
 * goes on, with the task that was left.
 */
SYM_FUNC_START(hosted_switch_stack)
	sub	sp, sp, #96
	stp	x19, x20, [sp, #0]
	stp	x21, x22, [sp, #16]
	stp	x23, x24, [sp, #32]
	stp	x25, x26, [sp, #48]
	stp	x27, x28, [sp, #64]
	stp	x29, x30, [sp, #80]
	mov	x9, sp
	str	x9, [x0]
	mov	sp, x1
	ldp	x19, x20, [sp, #0]
	ldp	x21, x22, [sp, #16]
	ldp	x23, x24, [sp, #32]
	ldp	x25, x26, [sp, #48]
	ldp	x27, x28, [sp, #64]
	ldp	x29, x30, [sp, #80]
	add	sp, sp, #96
	mov	x0, x2
	ret
SYM_FUNC_END(hosted_switch_stack)

/*
 * A new kernel thread arrives here from hosted_switch_stack(), with the task that was left in
 * x0 and, from the frame copy_thread() made, its function in x19 and the argument in x20. The
 * stack is 16 bytes aligned.
 */
SYM_FUNC_START(hosted_thread_start)
	bl	schedule_tail
	mov	x0, x20
	blr	x19
	/*
	 * A kernel thread's function returns only after it has made the task a guest process
	 * (kernel_execve), to go and run it.
	 */
	bl	hosted_guest
	brk	#0x3e8
SYM_FUNC_END(hosted_thread_start)

/*
 * A task made by a guest process's fork or clone arrives here from hosted_switch_stack(), with
 * the task that was left in x0. Its registers are the copy copy_thread() made.
 */
SYM_FUNC_START(hosted_fork_start)
	bl	schedule_tail
	bl	hosted_guest
	brk	#0x3e8
SYM_FUNC_END(hosted_fork_start)

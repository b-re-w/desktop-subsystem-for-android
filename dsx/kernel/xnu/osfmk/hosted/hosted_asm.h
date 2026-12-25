/* SPDX-License-Identifier: Apache-2.0 */
/*
 * How assembly code reaches the data of the processor it runs on, and the end of its stack. The
 * file that uses it includes assym.s.
 */
#ifndef _HOSTED_HOSTED_ASM_H_
#define _HOSTED_HOSTED_ASM_H_

#if CONFIG_HOSTED
/*
 * The same as hosted_stack_end() in cpu_data.h. LOAD_STACK gives what STACK_FIELD takes to reach the
 * words of the struct thread_kernel_state at the top of the stack that runs.
 */
#define LOAD_STACK(reg)				  \
	leaq	-0x1000(%rsp), reg		; \
	orq	$0x3fff, reg
#define STACK_FIELD(field, reg)	(0x1001 - IKS_SIZE + field)(reg)

#define LOAD_CPU_DATA(reg)			  \
	LOAD_STACK(reg)				; \
	movq	STACK_FIELD(KSS_CPU_DATA, reg), reg
#define CPU_FIELD(field, reg)	field(reg)

/*
 * At a switch, with interrupts off. The level is the processor's: it goes on in the next stack as it
 * is in this one. `level` is 32 bits of a register, which this uses whole.
 */
#define LOAD_LEVEL_AND_THREAD(level, thread, new)  \
	LOAD_STACK(thread)			; \
	movl	STACK_FIELD(KSS_PREEMPTION_LEVEL, thread), level ; \
	movq	new, thread
/* The end of the next stack, whose struct thread_kernel_state is at `top`. */
#define STORE_STACK_END(top, data, level, thread, scratch) \
	movq	data, KSS_CPU_DATA(top)		; \
	movq	thread, KSS_THREAD(top)		; \
	movl	level, KSS_PREEMPTION_LEVEL(top) ; \
	movslq	CPU_NUMBER_GS(data), scratch	; \
	movq	scratch, KSS_CPU_NUMBER(top)
#else
#define LOAD_CPU_DATA(reg)
#define CPU_FIELD(field, reg)	%gs:field
#define LOAD_LEVEL_AND_THREAD(level, thread, new)
#define STORE_STACK_END(top, data, level, thread, scratch)
#endif

#endif /* _HOSTED_HOSTED_ASM_H_ */

/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What a thread of a program does last in the kernel.
 */
#include <mach/mach_types.h>
#include <kern/ast.h>
#include <kern/policy_internal.h>
#include <kern/thread.h>
#include <machine/machine_routines.h>

#include <hosted/hosted.h>

extern void hosted_to_program(void) __attribute__((noreturn));

/* At the beginning of the thread's stack, with interrupts off (hosted_entry.s). */
void
hosted_to_program(void)
{
	thread_t thread = current_thread();

	for (;;) {
		thread->iotier_override = THROTTLE_LEVEL_NONE;
		if (*ast_pending() == AST_NONE) {
			break;
		}
		/* It lets interrupts in, and may end in thread_exception_return() again. */
		ast_taken_user();
		(void)ml_set_interrupts_enabled(FALSE);
	}
	hosted_not_yet("the code of a program");
}

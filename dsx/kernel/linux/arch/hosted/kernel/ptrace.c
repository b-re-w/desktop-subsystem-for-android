// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a debugger and /proc ask of a guest process's thread that the host still holds. The
 * requests of a debugger in the layouts of the host's processor are in ptrace_<processor>.c.
 */

#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/sched/task_stack.h>
#include <linux/syscalls.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/ptrace.h>
#include <asm/syscall.h>

/*
 * What a task that waits in the kernel is doing, for /proc/<pid>/syscall, also when no debugger
 * traces it. A system call's number, its arguments and the address after it come with the call,
 * but its stack pointer does not, nor does anything of a fault the task waits in: the host hands
 * over the call alone. So those are asked of the host's thread, into a copy, which costs nothing
 * until somebody asks. The task's own registers stay as they are, since it may run again
 * meanwhile, which the second look at it finds.
 *
 * A thread that the host let go cannot be asked. One that waits in a call the host's kernel
 * carries out left word of it: of a call that never came here, all there is to say, and of one
 * that this kernel had it make, whose arguments the task has, its stack pointer. One that runs
 * its own code is running, however its task sleeps. So is one that a processor took up since the
 * first look: nobody waits for it to leave its code.
 */
int __real_task_current_syscall(struct task_struct *target, struct syscall_info *info);

int __wrap_task_current_syscall(struct task_struct *target, struct syscall_info *info)
{
	unsigned long registers[HOSTED_REGISTERS];
	struct pt_regs *regs = (struct pt_regs *)registers;
	unsigned long arguments[6];
	unsigned int at;
	unsigned long switches, told;
	unsigned int state;

	if (target == current) {
		hosted_regs_whole(current);
		return __real_task_current_syscall(target, info);
	}
	state = READ_ONCE(target->__state);
	if (unlikely(!state))
		return -EAGAIN;
	switches = wait_task_inactive(target, state);
	if (unlikely(!switches) || __real_task_current_syscall(target, info))
		return -EAGAIN;
	if (!target->thread.whole && target->thread.guest) {
		while ((told = hosted_host->guest_registers(target->thread.guest, registers)) ==
		       HOSTED_REGISTERS_HELD) {
			/* It did not run since, so another question about it is all that holds it. */
			if (wait_task_inactive(target, state) != switches)
				return -EAGAIN;
			cond_resched();
		}
		if (!told)
			return -EAGAIN;
		info->sp = hosted_stack_of(regs);
		if (told == HOSTED_REGISTERS_ALL) {
			info->data.instruction_pointer = instruction_pointer(regs);
		} else if (!target->thread.in_syscall) {
			hosted_syscall_enter(regs);
			info->data.instruction_pointer = instruction_pointer(regs);
			info->data.nr = syscall_get_nr(target, regs);
			syscall_get_arguments(target, regs, arguments);
			for (at = 0; at < ARRAY_SIZE(arguments); at++)
				info->data.args[at] = arguments[at];
		}
	}
	if (unlikely(wait_task_inactive(target, state) != switches))
		return -EAGAIN;
	return 0;
}

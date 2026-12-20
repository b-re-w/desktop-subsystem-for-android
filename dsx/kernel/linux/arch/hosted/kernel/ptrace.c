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

/*
 * What a task that waits in the kernel is doing, for /proc/<pid>/syscall, also when no debugger
 * traces it. A system call's number, its arguments and the address after it come with the call,
 * but its stack pointer does not, nor does anything of a fault the task waits in: the host hands
 * over the call alone. So those are asked of the host's thread, into a copy, which costs nothing
 * until somebody asks. The task's own registers stay as they are, since it may run again
 * meanwhile, which the second look at it finds.
 */
int __real_task_current_syscall(struct task_struct *target, struct syscall_info *info);

int __wrap_task_current_syscall(struct task_struct *target, struct syscall_info *info)
{
	unsigned long registers[HOSTED_REGISTERS];
	struct pt_regs *regs = (struct pt_regs *)registers;
	unsigned long switches;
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
		if (!hosted_host->guest_registers(target->thread.guest, registers))
			return -EAGAIN;
		info->sp = hosted_stack_of(regs);
		info->data.instruction_pointer = instruction_pointer(regs);
	}
	if (unlikely(wait_task_inactive(target, state) != switches))
		return -EAGAIN;
	return 0;
}

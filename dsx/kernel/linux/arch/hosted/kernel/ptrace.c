// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What a debugger does to a guest process beyond the kernel's common requests.
 */

#include <linux/ptrace.h>
#include <linux/sched.h>

void ptrace_disable(struct task_struct *child)
{
	/* A detached process keeps no debugger state of the architecture's. */
}

long arch_ptrace(struct task_struct *child, long request,
		 unsigned long address, unsigned long data)
{
	return ptrace_request(child, request, address, data);
}

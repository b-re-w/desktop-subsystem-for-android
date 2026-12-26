// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The system calls of a guest process by number: x86-64's table, read from the kernel's own
 * list (Makefile.syscalls). A call's function is given the six argument registers whatever
 * it takes of them.
 */

#include <linux/errno.h>

typedef long (*hosted_syscall_t)(unsigned long, unsigned long, unsigned long,
				 unsigned long, unsigned long, unsigned long);

#ifdef CONFIG_HOSTED_WASM
/*
 * WebAssembly calls only a function of the type the pointer names (asm/syscall_wrapper.h), and the
 * kernel's own answer for a call there is none of takes nothing.
 */
static long no_syscall(unsigned long a0, unsigned long a1, unsigned long a2, unsigned long a3,
		       unsigned long a4, unsigned long a5)
{
	return -ENOSYS;
}
#define sys_ni_syscall no_syscall
#endif

#define __SYSCALL_NORETURN __SYSCALL
/* A memfd answers the ashmem driver's ioctls too (memfd_ashmem.c). */
#ifdef CONFIG_HOSTED_MEMFD_ASHMEM
#define sys_ioctl hosted_sys_ioctl
#endif
/* ARM64 without programs of 32 bits refuses their personality (abi_arm64.c). */
#ifdef CONFIG_HOSTED_ARM64
#define sys_personality hosted_sys_personality
#endif
/* A guest process runs the 64-bit programs alone: a call's 32-bit form is not this kernel's. */
#define __SYSCALL_WITH_COMPAT(nr, native, compat) __SYSCALL(nr, native)

#define __SYSCALL(nr, sym) \
	extern long sym(unsigned long, unsigned long, unsigned long, \
			unsigned long, unsigned long, unsigned long);
#include <asm/syscall_table_64.h>
#undef __SYSCALL

#define __SYSCALL(nr, sym) [nr] = sym,
const hosted_syscall_t hosted_syscalls[] = {
#include <asm/syscall_table_64.h>
};
#undef __SYSCALL

const unsigned long hosted_syscall_count = sizeof(hosted_syscalls) / sizeof(hosted_syscalls[0]);

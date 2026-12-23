/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SYSCALL_WRAPPER_H
#define _ASM_HOSTED_SYSCALL_WRAPPER_H

/*
 * WebAssembly calls through a pointer only a function of exactly the type the call names. The
 * table of system calls gives each the six argument registers whatever it takes of them, so
 * every system call is a function of six here, which passes on those it takes.
 */
#define HOSTED_SYSCALL_ARGUMENTS						\
	unsigned long a0, unsigned long a1, unsigned long a2,			\
	unsigned long a3, unsigned long a4, unsigned long a5

#define __HOSTED_TAKES1	a0
#define __HOSTED_TAKES2	a0, a1
#define __HOSTED_TAKES3	a0, a1, a2
#define __HOSTED_TAKES4	a0, a1, a2, a3
#define __HOSTED_TAKES5	a0, a1, a2, a3, a4
#define __HOSTED_TAKES6	a0, a1, a2, a3, a4, a5

#define SYSCALL_DEFINE0(sname)							\
	SYSCALL_METADATA(_##sname, 0);						\
	static long __do_sys_##sname(void);					\
	asmlinkage long sys_##sname(HOSTED_SYSCALL_ARGUMENTS);			\
	ALLOW_ERROR_INJECTION(sys_##sname, ERRNO);				\
	asmlinkage long sys_##sname(HOSTED_SYSCALL_ARGUMENTS)			\
	{									\
		return __do_sys_##sname();					\
	}									\
	static long __do_sys_##sname(void)

#define __SYSCALL_DEFINEx(x, name, ...)						\
	asmlinkage long sys##name(HOSTED_SYSCALL_ARGUMENTS);			\
	ALLOW_ERROR_INJECTION(sys##name, ERRNO);				\
	static long __se_sys##name(__MAP(x, __SC_LONG, __VA_ARGS__));		\
	static inline long __do_sys##name(__MAP(x, __SC_DECL, __VA_ARGS__));	\
	asmlinkage long sys##name(HOSTED_SYSCALL_ARGUMENTS)			\
	{									\
		return __se_sys##name(__HOSTED_TAKES##x);			\
	}									\
	static long __se_sys##name(__MAP(x, __SC_LONG, __VA_ARGS__))		\
	{									\
		long ret = __do_sys##name(__MAP(x, __SC_CAST, __VA_ARGS__));	\
										\
		__MAP(x, __SC_TEST, __VA_ARGS__);				\
		return ret;							\
	}									\
	static inline long __do_sys##name(__MAP(x, __SC_DECL, __VA_ARGS__))

/* A call this kernel is built without: the table finds one that says so. */
#define COND_SYSCALL(name)							\
	asmlinkage long sys_##name(HOSTED_SYSCALL_ARGUMENTS);			\
	asmlinkage long __weak sys_##name(HOSTED_SYSCALL_ARGUMENTS)		\
	{									\
		return -ENOSYS;							\
	}

/* The 32-bit programs' calls are none of this kernel's. */
#define COND_SYSCALL_COMPAT(name)

#endif

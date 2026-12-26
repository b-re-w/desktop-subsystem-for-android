/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_WRAPS_CALL_H
#define _ASM_HOSTED_WRAPS_CALL_H

/*
 * A system call of the kernel's that ours stands before (the --wrap options in the Makefile).
 * HOSTED_WRAPS_CALL2(getrusage, int, who, struct rusage __user *, usage) begins ours like
 * SYSCALL_DEFINE2 does the kernel's, and hosted_real_getrusage(who, usage) in it is the kernel's own.
 */
#include <linux/syscalls.h>

#define HOSTED_WRAPS_CALL1(name, ...) HOSTED_WRAPS_CALLx(1, _##name, __VA_ARGS__)
#define HOSTED_WRAPS_CALL2(name, ...) HOSTED_WRAPS_CALLx(2, _##name, __VA_ARGS__)
#define HOSTED_WRAPS_CALL3(name, ...) HOSTED_WRAPS_CALLx(3, _##name, __VA_ARGS__)
#define HOSTED_WRAPS_CALL4(name, ...) HOSTED_WRAPS_CALLx(4, _##name, __VA_ARGS__)
#define HOSTED_WRAPS_CALL6(name, ...) HOSTED_WRAPS_CALLx(6, _##name, __VA_ARGS__)

#ifdef CONFIG_HOSTED_WASM
/* Every system call takes all six argument registers there (asm/syscall_wrapper.h). */
#define __HOSTED_FILLS1	, 0, 0, 0, 0, 0
#define __HOSTED_FILLS2	, 0, 0, 0, 0
#define __HOSTED_FILLS3	, 0, 0, 0
#define __HOSTED_FILLS4	, 0, 0
#define __HOSTED_FILLS6
#define __HOSTED_GIVES(type, name) (__force unsigned long)(name)

#define HOSTED_WRAPS_CALLx(x, name, ...)					\
	long __real_sys##name(HOSTED_SYSCALL_ARGUMENTS);			\
	long __wrap_sys##name(HOSTED_SYSCALL_ARGUMENTS);			\
	static __always_inline long						\
	hosted_real##name(__MAP(x, __SC_DECL, __VA_ARGS__))			\
	{									\
		return __real_sys##name(__MAP(x, __HOSTED_GIVES, __VA_ARGS__)	\
					__HOSTED_FILLS##x);			\
	}									\
	static long hosted_wrap##name(__MAP(x, __SC_DECL, __VA_ARGS__));	\
	static __always_inline long						\
	hosted_takes##name(__MAP(x, __SC_LONG, __VA_ARGS__))			\
	{									\
		return hosted_wrap##name(__MAP(x, __SC_CAST, __VA_ARGS__));	\
	}									\
	long __wrap_sys##name(HOSTED_SYSCALL_ARGUMENTS)				\
	{									\
		return hosted_takes##name(__HOSTED_TAKES##x);			\
	}									\
	static long hosted_wrap##name(__MAP(x, __SC_DECL, __VA_ARGS__))
#else
#define HOSTED_WRAPS_CALLx(x, name, ...)					\
	long __real_sys##name(__MAP(x, __SC_DECL, __VA_ARGS__));		\
	long __wrap_sys##name(__MAP(x, __SC_DECL, __VA_ARGS__));		\
	static __always_inline long						\
	hosted_real##name(__MAP(x, __SC_DECL, __VA_ARGS__))			\
	{									\
		return __real_sys##name(__MAP(x, __SC_ARGS, __VA_ARGS__));	\
	}									\
	long __wrap_sys##name(__MAP(x, __SC_DECL, __VA_ARGS__))
#endif

#endif

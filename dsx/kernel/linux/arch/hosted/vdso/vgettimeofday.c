// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The vDSO's functions, under the names the processor's Linux gives them. This is a program's
 * code, linked into the vDSO and not into the kernel. The kernel's own code does the work
 * (lib/vdso/gettimeofday.c, which the Makefile includes before this file).
 *
 * On a host whose kernel runs the guest's code itself (kernel/pass.c), the clocks the host's
 * kernel answers for a guest process are read with the host's own function, which its vDSO has:
 * it gives what the call would give, to the nanosecond. What this kernel wrote on the page
 * may be old there, since no processor of this kernel's need run while a program does: so a
 * coarse clock and time(), which are read from the page alone, are not taken from it.
 */

#include <linux/kconfig.h>
#include <linux/time.h>
#include <linux/types.h>

#include <asm/unistd.h>
#include <asm/vdso/gettimeofday.h>

/* The kernel's symbols are hidden from what loads it; these are what a program looks up. */
#define EXPORTED	__attribute__((visibility("default")))

#ifdef CONFIG_HOSTED_ARM64
#define NAME(function)	__kernel_##function
#define ALSO(function, type, arguments)
#else
#define NAME(function)	__vdso_##function
/* x86-64's vDSO has each function under the C library's name too. */
#define ALSO(function, type, arguments)				\
	type function arguments __attribute__((weak, alias("__vdso_" #function))) EXPORTED;
#endif

/* The clocks the host's kernel answers for a guest process (pass.calls), as bits. */
#define HOST_WALL	(BIT(CLOCK_REALTIME) | BIT(CLOCK_REALTIME_COARSE))
#define HOST_MONOTONIC	(BIT(CLOCK_MONOTONIC) | BIT(CLOCK_MONOTONIC_COARSE))

/* The kernel's page of the time, which is the second one in a time namespace. */
static __always_inline const struct vdso_time_data *kernels_page(const struct vdso_time_data *vd)
{
	if (IS_ENABLED(CONFIG_TIME_NS) &&
	    unlikely(vd->clock_data[0].clock_mode == VDSO_CLOCKMODE_TIMENS))
		return __arch_get_vdso_u_timens_data(vd);
	return vd;
}

static __always_inline int read_clock(clockid_t clock, struct __kernel_timespec *time)
{
	const struct vdso_time_data *vd = __arch_get_vdso_u_time_data();
	const struct vdso_time_data *kernels = kernels_page(vd);

	if (unlikely(kernels->arch_data.host_clock) && (u32)clock < 32 &&
	    ((HOST_WALL | HOST_MONOTONIC) & BIT(clock))) {
		const struct timens_offset *later = &vd->clock_data[0].offset[clock];
		long error = hosted_vdso_host_clock(kernels, clock, time);

		/*
		 * A time namespace has the host's wall clock, and a monotonic clock of its own, ahead
		 * of the host's or behind it. The host's function says the host's time also when it
		 * makes the system call itself (kernel/pass_here.c).
		 */
		if (kernels != vd && !error && (HOST_MONOTONIC & BIT(clock))) {
			time->tv_sec += later->sec;
			time->tv_nsec += later->nsec;
			if (time->tv_nsec >= NSEC_PER_SEC) {
				time->tv_nsec -= NSEC_PER_SEC;
				time->tv_sec++;
			}
		}
		return error;
	}
	return __cvdso_clock_gettime(clock, time);
}

int EXPORTED NAME(clock_gettime)(clockid_t clock, struct __kernel_timespec *time);
int NAME(clock_gettime)(clockid_t clock, struct __kernel_timespec *time)
{
	return read_clock(clock, time);
}
ALSO(clock_gettime, int, (clockid_t clock, struct __kernel_timespec *time))

int EXPORTED NAME(gettimeofday)(struct __kernel_old_timeval *time, struct timezone *zone);
int NAME(gettimeofday)(struct __kernel_old_timeval *time, struct timezone *zone)
{
	const struct vdso_time_data *vd = kernels_page(__arch_get_vdso_u_time_data());
	struct __kernel_timespec now;

	if (likely(!vd->arch_data.host_clock))
		return __cvdso_gettimeofday(time, zone);
	if (time) {
		if (hosted_vdso_host_clock(vd, CLOCK_REALTIME, &now))
			return gettimeofday_fallback(time, zone);
		time->tv_sec = now.tv_sec;
		time->tv_usec = (u32)now.tv_nsec / NSEC_PER_USEC;
	}
	/* The time zone is this kernel's. */
	return zone ? __cvdso_gettimeofday(NULL, zone) : 0;
}
ALSO(gettimeofday, int, (struct __kernel_old_timeval *time, struct timezone *zone))

int EXPORTED NAME(clock_getres)(clockid_t clock, struct __kernel_timespec *resolution);
int NAME(clock_getres)(clockid_t clock, struct __kernel_timespec *resolution)
{
	const struct vdso_time_data *vd = kernels_page(__arch_get_vdso_u_time_data());

	/* A coarse clock of the host's goes by the host's tick, which only the host knows. */
	if (unlikely(vd->arch_data.host_clock) && (u32)clock < 32 && (VDSO_COARSE & BIT(clock)))
		return clock_getres_fallback(clock, resolution);
	return __cvdso_clock_getres(clock, resolution);
}
ALSO(clock_getres, int, (clockid_t clock, struct __kernel_timespec *resolution))

#ifndef CONFIG_HOSTED_ARM64
__kernel_old_time_t EXPORTED __vdso_time(__kernel_old_time_t *time);
__kernel_old_time_t __vdso_time(__kernel_old_time_t *time)
{
	struct __kernel_timespec now;

	if (likely(!kernels_page(__arch_get_vdso_u_time_data())->arch_data.host_clock))
		return __cvdso_time(time);
	read_clock(CLOCK_REALTIME, &now);
	if (time)
		*time = now.tv_sec;
	return now.tv_sec;
}
ALSO(time, __kernel_old_time_t, (__kernel_old_time_t *time))

/*
 * Which of the kernel's processors the thread runs on. The host moves a thread's code without
 * telling the code, and a note of it in the thread's own processor would cost every thread that
 * moves a trip to its process, asked for or not: so who asks makes the call.
 */
long EXPORTED __vdso_getcpu(unsigned int *cpu, unsigned int *node, void *unused);
long __vdso_getcpu(unsigned int *cpu, unsigned int *node, void *unused)
{
	return hosted_vdso_call(__NR_getcpu, (unsigned long)cpu, (unsigned long)node);
}
ALSO(getcpu, long, (unsigned int *cpu, unsigned int *node, void *unused))
#endif

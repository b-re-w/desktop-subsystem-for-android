// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The trace of the graphics devices, /sys/kernel/tracing/instances/drm, is there from when somebody
 * turns it on.
 *
 * Nothing but /sys/module/drm/parameters/trace (drm.trace on the command line) has messages go
 * there. DRM makes it as the kernel starts all the same, and a trace that is made by name has its
 * full size at once, where the kernel's own waits at its smallest: 1.4 MiB for each processor, 31
 * MiB with 22 of them, all zeros. So it is made as the parameter is first set to something, before
 * a message can go there, and keeps what it recorded once the parameter is 0 again.
 *
 * DRM writes an error to it as well as to the kernel's log. Before it is there, the log alone has it.
 */

#include <linux/kernel.h>
#include <linux/kstrtox.h>
#include <linux/moduleparam.h>

#include <drm/drm_print.h>

void __real_drm_trace_init(void);
void __wrap_drm_trace_init(void);
extern const struct kernel_param_ops __wrap_param_ops_ulong;

/* DRM starts: before that the kernel's command line may set the parameter. Then: it is there. */
static bool started, made;

/* The parameters' lock is held, or no program runs yet. */
static void make(void)
{
	if (made)
		return;
	__real_drm_trace_init();
	made = true;
}

void __wrap_drm_trace_init(void)
{
	started = true;
	if (__drm_debug_trace)
		make();
}

static int set_ulong(const char *text, const struct kernel_param *parameter)
{
	unsigned long value;

	if (parameter->arg == &__drm_debug_trace && started && !kstrtoul(text, 0, &value) && value)
		make();
	return param_set_ulong(text, parameter);
}

/* What every parameter of this type that is built in uses, in place of the kernel's own. */
const struct kernel_param_ops __wrap_param_ops_ulong = {
	.set = set_ulong,
	.get = param_get_ulong,
};

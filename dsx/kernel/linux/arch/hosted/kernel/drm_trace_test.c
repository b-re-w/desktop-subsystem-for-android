// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_no_trace_has_buffers_before_somebody_turns_it_on
 *
 * Once the kernel has started, the only trace is its own, at its smallest: two pages for each
 * processor. The trace of the graphics devices is there as soon as its parameter is set, at its
 * full size, and stays when that is 0 again.
 */

#include <linux/cpumask.h>
#include <linux/init.h>
#include <linux/moduleparam.h>
#include <linux/mutex.h>
#include <linux/ring_buffer.h>

#include <drm/drm_print.h>

#include "../../../kernel/trace/trace.h"

extern const struct kernel_param_ops __wrap_param_ops_ulong;

static const struct kernel_param parameter = {
	.name = "drm.trace",
	.ops = &__wrap_param_ops_ulong,
	.arg = &__drm_debug_trace,
};

static unsigned long largest(struct trace_array *trace)
{
	unsigned long most = 0;
	int cpu;

	for_each_online_cpu(cpu)
		most = max(most, ring_buffer_size(trace->array_buffer.buffer, cpu));
	return most;
}

/* How many bytes the trace "drm" has for a processor, 0 when there is none. */
static unsigned long drm_trace(void)
{
	struct trace_array *trace;

	guard(mutex)(&trace_types_lock);
	trace = trace_array_find("drm");
	return trace ? largest(trace) : 0;
}

static int __init drm_trace_test(void)
{
	unsigned long on, off;
	struct trace_array *trace;
	bool good = true;

	mutex_lock(&trace_types_lock);
	list_for_each_entry(trace, &ftrace_trace_arrays, list) {
		if ((trace->flags & TRACE_ARRAY_FL_GLOBAL) && largest(trace) <= 2 * PAGE_SIZE)
			continue;
		pr_info("hosted_drm_trace: the trace %s has %lu bytes for a processor\n",
			trace->name ?: "of the kernel", largest(trace));
		good = false;
	}
	mutex_unlock(&trace_types_lock);

	good &= !parameter.ops->set("0", &parameter) && !drm_trace();
	good &= !parameter.ops->set("0x1", &parameter) && __drm_debug_trace == 1;
	on = drm_trace();
	good &= !parameter.ops->set("0", &parameter) && !__drm_debug_trace;
	off = drm_trace();
	good &= on > 2 * PAGE_SIZE && off == on;
	/* Nobody reads what was recorded meanwhile. */
	drm_trace_cleanup();
	pr_info("hosted_drm_trace: %s: %lu bytes for a processor once it is on, %lu after\n",
		good ? "PASSED" : "FAILED", on, off);
	return 0;
}
late_initcall(drm_trace_test);

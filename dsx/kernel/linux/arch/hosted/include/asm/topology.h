/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_TOPOLOGY_H
#define _ASM_HOSTED_TOPOLOGY_H

#include <asm-generic/topology.h>

struct cpumask;

/* The processors that count as sharing a cache with `cpu`, itself among them (kernel/smp.c). */
const struct cpumask *cpu_coregroup_mask(int cpu);

#endif

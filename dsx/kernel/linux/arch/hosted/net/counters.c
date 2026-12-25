// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The counters of a firewall's rules take memory for the rules there are.
 *
 * Each rule counts packets for each processor. The kernel takes these counters 256 at a time, 4 KiB
 * for every processor, and begins anew for every table. Android has about eight tables, for IPv4
 * and for IPv6, and most have a few rules: on a computer with 22 processors a table with one rule
 * takes 88 KiB. Here they are taken 16 at a time.
 *
 * A rule's counter says by where it is that it is the first of its block, which then goes with it,
 * so blocks are aligned to their size. The two functions are the kernel's own but for that size
 * (net/netfilter/x_tables.c, --wrap in the Makefile).
 */

#include <linux/netfilter/x_tables.h>
#include <linux/percpu.h>

#define BLOCK	(16 * sizeof(struct xt_counters))

bool __wrap_xt_percpu_counter_alloc(struct xt_percpu_counter_alloc_state *state,
				    struct xt_counters *counter);
bool __wrap_xt_percpu_counter_alloc(struct xt_percpu_counter_alloc_state *state,
				    struct xt_counters *counter)
{
	/* The rule itself counts then. */
	if (nr_cpu_ids <= 1)
		return true;

	if (!state->mem) {
		state->mem = __alloc_percpu(BLOCK, BLOCK);
		if (!state->mem)
			return false;
	}
	counter->pcnt = (__force unsigned long)(state->mem + state->off);
	state->off += sizeof(*counter);
	if (state->off == BLOCK) {
		state->mem = NULL;
		state->off = 0;
	}
	return true;
}

void __wrap_xt_percpu_counter_free(struct xt_counters *counter);
void __wrap_xt_percpu_counter_free(struct xt_counters *counter)
{
	unsigned long first = counter->pcnt;

	if (nr_cpu_ids > 1 && !(first & (BLOCK - 1)))
		free_percpu((void __percpu *)first);
}

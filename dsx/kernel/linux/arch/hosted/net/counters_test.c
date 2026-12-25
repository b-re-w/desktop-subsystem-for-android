// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_the_counters_of_a_firewalls_rules_take_memory_for_the_rules_there_are
 *
 * Many tables of one rule take little, each rule of a table of many has counters that no other has,
 * and all of them go with their rules.
 */

#include <linux/cpumask.h>
#include <linux/init.h>
#include <linux/netfilter/x_tables.h>
#include <linux/percpu.h>
#include <linux/slab.h>

#define TABLES	256
#define RULES	100

static int __init counters_test(void)
{
	struct xt_counters *rules = kcalloc(TABLES + RULES, sizeof(*rules), GFP_KERNEL);
	struct xt_percpu_counter_alloc_state many = { 0 };
	unsigned long before = pcpu_nr_pages(), took = 0;
	unsigned int at, cpu, made = 0, wrong = 0;

	if (!rules)
		goto out;
	for (at = 0; at < TABLES; at++) {
		struct xt_percpu_counter_alloc_state one = { 0 };

		if (!xt_percpu_counter_alloc(&one, &rules[at]))
			goto out;
		made++;
	}
	took = pcpu_nr_pages() - before;
	for (at = 0; at < RULES; at++) {
		if (!xt_percpu_counter_alloc(&many, &rules[TABLES + at]))
			goto out;
		made++;
	}
	for (at = 0; at < made; at++)
		for_each_possible_cpu(cpu)
			xt_get_per_cpu_counter(&rules[at], cpu)->pcnt += at * nr_cpu_ids + cpu + 1;
	for (at = 0; at < made; at++)
		for_each_possible_cpu(cpu)
			if (xt_get_per_cpu_counter(&rules[at], cpu)->pcnt !=
			    at * nr_cpu_ids + cpu + 1)
				wrong++;
out:
	/* As the kernel does with a table: the first of a block first. */
	for (at = 0; at < made; at++)
		xt_percpu_counter_free(&rules[at]);
	/* A page for each table and processor is what they took before. */
	pr_info("hosted_counters: %s: %u tables of a rule took %lu pages on %u processors, %u rules counted, %u wrong\n",
		made == TABLES + RULES && !wrong &&
				took <= TABLES / 2 * num_possible_cpus() ?
			"PASSED" : "FAILED",
		TABLES, took, num_possible_cpus(), made, wrong);
	kfree(rules);
	return 0;
}
late_initcall(counters_test);

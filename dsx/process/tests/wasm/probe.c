/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What the browser's own steps cost: a call into another instance, and a task that lets another
 * one run. Built for WebAssembly only.
 */
#include <stdint.h>

#define EXPORT(name) __attribute__((export_name(#name)))
#define IMPORT(name) __attribute__((import_module("host"), import_name(#name)))

IMPORT(suspend) void suspend(void);
IMPORT(load) uint32_t load(uint32_t at);

static uint32_t words[1024];

/* The accessor another instance's code calls to reach a shared page. */
EXPORT(own_load) uint32_t own_load(uint32_t at)
{
	return words[at & 1023];
}

EXPORT(load_direct) uint32_t load_direct(uint32_t count)
{
	uint32_t sum = 0;

	for (uint32_t i = 0; i < count; i++)
		sum += ((volatile uint32_t *)words)[(i + sum) & 1023];
	return sum;
}

EXPORT(load_other) uint32_t load_other(uint32_t count)
{
	uint32_t sum = 0;

	for (uint32_t i = 0; i < count; i++)
		sum += load(i + sum);
	return sum;
}

EXPORT(suspend_often) uint32_t suspend_often(uint32_t count)
{
	for (uint32_t i = 0; i < count; i++)
		suspend();
	return count;
}

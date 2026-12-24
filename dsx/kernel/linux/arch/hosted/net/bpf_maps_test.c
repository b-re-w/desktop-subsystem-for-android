// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_a_map_with_a_value_for_each_processor_takes_memory_for_what_is_in_it
 *
 * A large map of that kind takes little memory while it is empty, holds as many elements as it was
 * made for and not one more, and is told of with the flags it was made with. A small one is made as
 * the kernel makes it, and may stand for a large one in a map of maps.
 */

#include <linux/bpf.h>
#include <linux/cpumask.h>
#include <linux/err.h>
#include <linux/fdtable.h>
#include <linux/init.h>
#include <linux/percpu.h>
#include <linux/slab.h>

#include "bpf_maps.h"

/* As Android's table of the time each process ran, and one that has no room to save anything. */
#define ENTRIES	1024
#define FEW	4
#define VALUE	256

int kern_sys_bpf(int cmd, union bpf_attr *attr, unsigned int size);

static struct bpf_map *__init make(u32 entries)
{
	union bpf_attr attr = {
		.map_type = BPF_MAP_TYPE_PERCPU_HASH,
		.key_size = sizeof(u32),
		.value_size = VALUE,
		.max_entries = entries,
	};
	int fd = kern_sys_bpf(BPF_MAP_CREATE, &attr, sizeof(attr));
	struct bpf_map *map;

	if (fd < 0)
		return ERR_PTR(fd);
	map = bpf_map_get(fd);
	close_fd(fd);
	return map;
}

static int __init add(struct bpf_map *map, u32 key, u8 *values)
{
	int error, left = 4;

	memset(values, key % 251 + 1, VALUE * num_possible_cpus());
	do
		error = bpf_percpu_hash_update(map, &key, values, BPF_NOEXIST);
	while (error == -ENOMEM && --left && hosted_bpf_map_room(map));
	return error;
}

static bool __init has(struct bpf_map *map, u32 key, u8 *values)
{
	size_t length = VALUE * num_possible_cpus();

	memset(values, 0, length);
	return !bpf_percpu_hash_copy(map, &key, values) &&
	       !memchr_inv(values, key % 251 + 1, length);
}

static int __init bpf_maps_test(void)
{
	unsigned long whole = PFN_UP((unsigned long)ENTRIES * VALUE * num_possible_cpus());
	u8 *values = kmalloc(VALUE * num_possible_cpus(), GFP_KERNEL);
	unsigned long before = pcpu_nr_pages(), empty;
	struct bpf_map *large = make(ENTRIES), *small = make(FEW);
	u32 added = 0, found = 0, key;
	int full = 0, more = 0;
	bool as_asked = false;

	empty = pcpu_nr_pages() - before;
	if (!values || IS_ERR(large) || IS_ERR(small))
		goto out;
	as_asked = !hosted_bpf_map_flags(large) && !hosted_bpf_map_flags(small) &&
		   !small->map_flags && large->ops->map_meta_equal(large, small);
	for (key = 0; key < ENTRIES; key++)
		added += !add(large, key, values);
	full = add(large, ENTRIES, values);
	for (key = 0; key < ENTRIES; key++)
		found += has(large, key, values);
	for (key = 0; key < FEW; key++)
		more += !add(small, key, values);
out:
	pr_info("hosted_bpf_maps: %s: an empty map took %lu pages of %lu, and %u of %u elements were added (one more: %d), %u found, %d of %d in a small one, flags %s\n",
		as_asked && empty <= whole / 4 && added == ENTRIES && full == -E2BIG &&
				found == ENTRIES && more == FEW ?
			"PASSED" : "FAILED",
		empty, whole, added, ENTRIES, full, found, more, FEW,
		as_asked ? "as asked" : "not as asked");
	if (!IS_ERR(large))
		bpf_map_put(large);
	if (!IS_ERR(small))
		bpf_map_put(small);
	kfree(values);
	return 0;
}
late_initcall(bpf_maps_test);

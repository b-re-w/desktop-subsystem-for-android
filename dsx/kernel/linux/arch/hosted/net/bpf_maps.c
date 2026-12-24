// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A map of BPF's with a value for each processor takes memory for the elements it has.
 *
 * Such a hash table (BPF_MAP_TYPE_PERCPU_HASH) is made with all its elements, unless whoever makes
 * it asks for BPF_F_NO_PREALLOC. An element then is a value for every processor there is, so what
 * is sized for a telephone's eight takes three times that on a computer with 22, for as long as the
 * kernel runs and used or not: Android's tables of how long each user and each process ran at which
 * clock rate take 14 MiB there, and nothing is ever written to them, as no processor here has clock
 * rates to choose from.
 *
 * So a large one is made as if it had been asked for with that flag, which every such map may have:
 * an element gets its memory when it is added, from a few that each processor has at hand and that
 * are made up for at once (kernel/bpf/memalloc.c). The map holds as many elements as before and
 * says so in the same way when it is full. A small one stays as it was: what the processors have at
 * hand would be more than its elements.
 *
 * Who asks for the map's flags is told the ones it was made with, as Android's loader compares them
 * and gives up on the programs of a file when they differ. The map's fdinfo shows it as it is.
 *
 * All else about such maps is the kernel's own (--wrap in the Makefile).
 */

#include <linux/bpf.h>
#include <linux/btf.h>
#include <linux/cpumask.h>
#include <linux/err.h>
#include <linux/init.h>
#include <linux/math.h>
#include <linux/percpu.h>
#include <linux/stddef.h>
#include <linux/syscalls.h>
#include <linux/uaccess.h>

#include "bpf_maps.h"

/* In a map's flags: BPF_F_NO_PREALLOC is this file's. No flag of BPF's is as high. */
#define ADDED		(1U << 31)
/* The most elements a processor has at hand of such a map (init_refill_work() there). */
#define AT_HAND		3

extern const struct bpf_map_ops __real_htab_percpu_map_ops;
extern struct bpf_map_ops __wrap_htab_percpu_map_ops;
struct bpf_map_ops __wrap_htab_percpu_map_ops __ro_after_init;

u32 hosted_bpf_map_flags(const struct bpf_map *map)
{
	return map->map_flags & ADDED ? map->map_flags & ~(ADDED | BPF_F_NO_PREALLOC) :
					map->map_flags;
}

static struct bpf_map *map_alloc(union bpf_attr *attr)
{
	u32 asked = attr->map_flags;
	struct bpf_map *map;

	if ((asked & BPF_F_NO_PREALLOC) || attr->max_entries / 2 <= AT_HAND * num_possible_cpus())
		return __real_htab_percpu_map_ops.map_alloc(attr);
	attr->map_flags = asked | BPF_F_NO_PREALLOC;
	map = __real_htab_percpu_map_ops.map_alloc(attr);
	attr->map_flags = asked;
	if (!IS_ERR(map))
		map->map_flags |= ADDED;
	return map;
}

/* bpf_map_meta_equal(), of maps as they were asked for: a small one may stand for a large one. */
static bool meta_equal(const struct bpf_map *one, const struct bpf_map *other)
{
	return one->map_type == other->map_type && one->key_size == other->key_size &&
	       one->value_size == other->value_size &&
	       hosted_bpf_map_flags(one) == hosted_bpf_map_flags(other) &&
	       btf_record_equal(one->record, other->record);
}

/* Before the first map, which the kernel's own programs may make as it starts. */
static int __init map_ops(void)
{
	__wrap_htab_percpu_map_ops = __real_htab_percpu_map_ops;
	__wrap_htab_percpu_map_ops.map_alloc = map_alloc;
	__wrap_htab_percpu_map_ops.map_meta_equal = meta_equal;
	return 0;
}
early_initcall(map_ops);

/*
 * What a processor has at hand is made up for with interrupts off, from memory that is there. When
 * that ran out, an allocation that may sleep brings more, which stays for the ones after it.
 */
bool hosted_bpf_map_room(const struct bpf_map *map)
{
	void __percpu *value;

	if (!(map->map_flags & ADDED))
		return false;
	value = __alloc_percpu(round_up(map->value_size, 8), 8);
	free_percpu(value);
	return value;
}

long __real_sys_bpf(int cmd, union bpf_attr __user *uattr, unsigned int size);
long __wrap_sys_bpf(int cmd, union bpf_attr __user *uattr, unsigned int size);

/* The kernel told a program of what `uattr` names. A map's flags are those it was asked for with. */
static long tell_flags(union bpf_attr __user *uattr)
{
	struct bpf_map *map;
	u32 fd, length;
	long error = 0;
	u64 info;

	if (get_user(fd, &uattr->info.bpf_fd) || get_user(length, &uattr->info.info_len) ||
	    get_user(info, &uattr->info.info))
		return -EFAULT;
	map = bpf_map_get(fd);
	/* It is a program, a link or a description of types. */
	if (IS_ERR(map))
		return 0;
	if ((map->map_flags & ADDED) && length >= offsetofend(struct bpf_map_info, map_flags))
		error = put_user(hosted_bpf_map_flags(map),
				 &((struct bpf_map_info __user *)u64_to_user_ptr(info))->map_flags);
	bpf_map_put(map);
	return error;
}

/* An update that found no memory for a new element tries again once there is some. */
static long update_again(union bpf_attr __user *uattr, unsigned int size)
{
	struct bpf_map *map;
	long done = -ENOMEM;
	int left;
	u32 fd;

	if (get_user(fd, &uattr->map_fd))
		return -EFAULT;
	map = bpf_map_get(fd);
	if (IS_ERR(map))
		return done;
	/* The first makes up for what the processor had at hand, and the next one finds it. */
	for (left = 3; done == -ENOMEM && left && hosted_bpf_map_room(map); left--)
		done = __real_sys_bpf(BPF_MAP_UPDATE_ELEM, uattr, size);
	bpf_map_put(map);
	return done;
}

long __wrap_sys_bpf(int cmd, union bpf_attr __user *uattr, unsigned int size)
{
	long done = __real_sys_bpf(cmd, uattr, size);

	if (cmd == BPF_OBJ_GET_INFO_BY_FD && !done)
		return tell_flags(uattr);
	if (cmd == BPF_MAP_UPDATE_ELEM && done == -ENOMEM)
		return update_again(uattr, size);
	return done;
}

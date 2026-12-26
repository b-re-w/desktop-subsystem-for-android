// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * A hash table of BPF's takes memory for the elements it has.
 *
 * Such a map is made with all its elements, unless whoever makes it asks for BPF_F_NO_PREALLOC, and
 * has them for as long as the kernel runs, used or not. Where an element has a value for every
 * processor there is (BPF_MAP_TYPE_PERCPU_HASH), what is sized for a telephone's eight takes three
 * times that on a computer with 22: Android's tables of how long each user and each process ran at
 * which clock rate take 14 MiB there, and nothing is ever written to them, as no processor here has
 * clock rates to choose from. Where it has one value (BPF_MAP_TYPE_HASH), Android's tables of what
 * each program sent and may do on the network have room for 5000 to 20000 each and take 2.5 MiB,
 * for the few hundred that are in them.
 *
 * So a large one is made as if it had been asked for with that flag, which every such map may have:
 * an element gets its memory when it is added, from a few that each processor has at hand and that
 * are made up for at once (kernel/bpf/memalloc.c). The map holds as many elements as before and
 * says so in the same way when it is full. A small one stays as it was: what the processors have at
 * hand could be more than its elements.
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
#include <linux/slab.h>
#include <linux/stddef.h>
#include <linux/syscalls.h>
#include <linux/uaccess.h>

#include "bpf_maps.h"

/* In a map's flags: BPF_F_NO_PREALLOC is this file's. No flag of BPF's is as high. */
#define ADDED		(1U << 31)
/*
 * The most elements a processor has at hand of such a map (init_refill_work() there): of one with a
 * value for each processor, and of one whose elements are of up to SMALL bytes. Of larger ones it
 * has fewer, in proportion.
 */
#define VALUES_AT_HAND	3
#define AT_HAND		96
#define SMALL		256

extern const struct bpf_map_ops __real_htab_percpu_map_ops;
extern struct bpf_map_ops __wrap_htab_percpu_map_ops;
struct bpf_map_ops __wrap_htab_percpu_map_ops __ro_after_init;

extern const struct bpf_map_ops __real_htab_map_ops;
extern struct bpf_map_ops __wrap_htab_map_ops;
struct bpf_map_ops __wrap_htab_map_ops __ro_after_init;

u32 hosted_bpf_map_flags(const struct bpf_map *map)
{
	return map->map_flags & ADDED ? map->map_flags & ~(ADDED | BPF_F_NO_PREALLOC) :
					map->map_flags;
}

/* Makes a map with `ops`, of whose elements all the processors have at most `at_hand` at hand. */
static struct bpf_map *make(const struct bpf_map_ops *ops, union bpf_attr *attr, u64 at_hand)
{
	u32 asked = attr->map_flags;
	struct bpf_map *map;

	if ((asked & BPF_F_NO_PREALLOC) || attr->max_entries <= at_hand)
		return ops->map_alloc(attr);
	attr->map_flags = asked | BPF_F_NO_PREALLOC;
	map = ops->map_alloc(attr);
	attr->map_flags = asked;
	if (!IS_ERR(map))
		map->map_flags |= ADDED;
	return map;
}

static struct bpf_map *percpu_map_alloc(union bpf_attr *attr)
{
	return make(&__real_htab_percpu_map_ops, attr,
		    2ULL * VALUES_AT_HAND * num_possible_cpus());
}

/* An element with one value. Its place in the table and its hash come before the key. */
static u64 element_size(u32 key, u32 value)
{
	return 3 * sizeof(void *) + round_up((u64)key, 8) + round_up((u64)value, 8);
}

static struct bpf_map *map_alloc(union bpf_attr *attr)
{
	u64 element = element_size(attr->key_size, attr->value_size);
	u64 at_hand = element < SMALL ? AT_HAND : max(AT_HAND * SMALL / element, 3ULL);

	return make(&__real_htab_map_ops, attr, at_hand * num_possible_cpus());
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
	__wrap_htab_percpu_map_ops.map_alloc = percpu_map_alloc;
	__wrap_htab_percpu_map_ops.map_meta_equal = meta_equal;
	__wrap_htab_map_ops = __real_htab_map_ops;
	__wrap_htab_map_ops.map_alloc = map_alloc;
	__wrap_htab_map_ops.map_meta_equal = meta_equal;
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
	void *element;

	if (!(map->map_flags & ADDED))
		return false;
	if (map->map_type == BPF_MAP_TYPE_HASH) {
		/* As the processor's own, with the word that keeps it on a list. */
		element = kmalloc(element_size(map->key_size, map->value_size) + sizeof(void *),
				  GFP_KERNEL_ACCOUNT);
		kfree(element);
		return element;
	}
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

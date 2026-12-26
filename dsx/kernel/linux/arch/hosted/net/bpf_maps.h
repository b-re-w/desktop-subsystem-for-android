/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_BPF_MAPS_H
#define _HOSTED_BPF_MAPS_H

#include <linux/bpf.h>

/* The flags `map` was asked for with, which are what a program is told of it. */
u32 hosted_bpf_map_flags(const struct bpf_map *map);

/*
 * An update of `map` found no memory for a new element, in a task that may sleep: has there be some
 * for the next one. False when there is none, or when `map` has all its memory from the start.
 */
bool hosted_bpf_map_room(const struct bpf_map *map);

#endif

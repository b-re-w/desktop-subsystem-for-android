/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The kernel gives each security module a place in the table of every hook, and as many places
 * as this header counts modules it knows. A module it does not count finds none and the kernel
 * stops as it starts ("Ran out of static slots"). The su guard (security/su_guard.c) is not one
 * it knows, so it is counted here, beside the capabilities, which are always there.
 */
#ifndef __HOSTED_LINUX_LSM_COUNT_H
#define __HOSTED_LINUX_LSM_COUNT_H

#include_next <linux/lsm_count.h>

#ifdef CONFIG_HOSTED_SU_GUARD
/* MAX_LSM_COUNT names this where it is used, so it counts what is here then. */
#undef CAPABILITIES_ENABLED
#define CAPABILITIES_ENABLED 1, 1,
#endif

#endif

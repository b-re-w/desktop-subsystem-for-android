/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_MMU_H
#define _ASM_HOSTED_MMU_H

/*
 * What the host keeps for one address space of guest processes: the memory attached to
 * their compartments. The kernel only holds it and hands it back to the host's calls.
 */
typedef struct {
	/* The host's name for the address space; 0 for one that holds no guest process. */
	unsigned long space;
	/* The pages the kernel gave the host with the space, to free when the space ends. */
	unsigned long queue;
} mm_context_t;

/* The pages of memory a space is given for the host's use: 2 to this power. */
#define HOSTED_QUEUE_ORDER	2

#endif

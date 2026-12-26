/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What the physical map asks for the memory of a program (hosted_space.c).
 */
#ifndef _HOSTED_HOSTED_SPACE_H_
#define _HOSTED_HOSTED_SPACE_H_

#include <stdbool.h>
#include <mach/mach_types.h>
#include <mach/vm_prot.h>
#include <mach/vm_types.h>
#include <i386/pmap.h>

__BEGIN_DECLS

/* Has the host make the process whose memory `pmap` says. False when it has no room for one. */
extern bool hosted_space_open(pmap_t pmap);

/* Ends it. Nobody uses the pmap any more. Does nothing for one that was never opened. */
extern void hosted_space_close(pmap_t pmap);

/*
 * On a host that has no compartments the host's own code is in the program's process, at addresses of the
 * program's that this kernel sets aside there. The first does that once for each program, before the host
 * makes its process, and the second for each of its threads: *at is where, or 0 where the host needs none.
 * Both wait for memory, and return false when the program has no room. The third gives a thread's back, once
 * the host said that its thread does not use them any more.
 */
extern bool hosted_space_host_pages(vm_map_t map);
extern bool hosted_space_thread_pages(vm_map_t map, vm_map_offset_t *at);
extern void hosted_space_thread_pages_gone(vm_map_t map, vm_map_offset_t at);

/* Has the host show the program from `start` to `end` what the tables say. */
extern void hosted_space_follow(pmap_t pmap, vm_map_offset_t start, vm_map_offset_t end);

/* The same, and when it returns no thread of the program has anything else. */
extern void hosted_space_flush(pmap_t pmap, vm_map_offset_t start, vm_map_offset_t end);

/* Counts a page as used so (VM_PROT_*), as its entry is made for a program that touched it. */
extern void hosted_space_used(pt_entry_t *ptep, vm_prot_t how);

/*
 * A program touched memory that the host does not show it (HOSTED_ACCESS_*). True when its tables
 * allow that, and then the host shows it from now on. False when it is a page fault.
 */
extern bool hosted_space_touch(pmap_t pmap, vm_map_offset_t va, unsigned int access);

/*
 * The physical address of the byte at `va` of a program, counted as used so (HOSTED_ACCESS_*), or 0
 * for a page fault. It is good up to the end of its page and while the caller holds pm_space_lock.
 * The bytes may be in the program's process (hosted_owners.h).
 */
extern pmap_paddr_t hosted_space_page(pmap_t pmap, vm_map_offset_t va, unsigned int access);

/* The host gave back memory that the processes of closed spaces used. In an interrupt. */
extern void hosted_queues_came(void);

/* Prints how much the host shows programs. */
extern void hosted_space_report(void);

__END_DECLS

#endif /* _HOSTED_HOSTED_SPACE_H_ */

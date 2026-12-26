/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What the physical map (i386/pmap_x86_common.c, x86_64/pmap.c) and the start of virtual memory
 * (i386/i386_vm_init.c) ask of the machine layer for a host program.
 */
#ifndef _HOSTED_HOSTED_PMAP_H_
#define _HOSTED_HOSTED_PMAP_H_

#include <stdbool.h>
#include <mach/vm_types.h>
#include <pexpert/i386/boot.h>
#include <i386/pmap.h>

__BEGIN_DECLS

/* The one range of physical memory there is, as a boot loader's memory map says it. */
extern EfiMemoryRange hosted_memory_map;

/* Finds where the host put the kernel, and starts virtual memory with it. */
extern void hosted_vm_init(boot_args *args);

/* Makes the kernel's first page tables, and says how many pages they take. */
extern pml4_entry_t *hosted_pmap_tables(unsigned int *tables);

/* Has the host make a part of physical memory ready before the kernel touches it. */
extern void hosted_memory_ready(pmap_paddr_t from, vm_size_t length);
/* The same, and false when the host has no memory for some of it. */
extern bool hosted_memory_take(pmap_paddr_t from, vm_size_t length);

/* Where a byte of physical memory is from the beginning of it, as the host counts. */
extern unsigned long hosted_memory_at(pmap_paddr_t pa);

/*
 * The physical address of the guest's first files, and how large they are in whole pages. They are
 * at the end of the memory, and no memory of the kernel's to give out. 0 when there are none.
 */
extern pmap_paddr_t hosted_first_files(vm_size_t *size);

/*
 * The physical address of the table for the GiB of the host's window that `va` is in, which every
 * program's compartment leads to from the start. 0 for other addresses, and where there is no
 * compartment that has the kernel.
 */
extern pmap_paddr_t hosted_shared_table(vm_map_offset_t va);

/* Has the host show from `start` to `end` what the kernel's page tables say. */
extern void hosted_views_follow(vm_map_offset_t start, vm_map_offset_t end);

/* Whether the kernel can write to all of these pages now, without a fault. */
extern bool hosted_views_write(vm_map_offset_t start, vm_size_t length);

/* Prints how much the host shows and holds for the kernel. */
extern void hosted_report_memory(void);

/* Walks the tables as a processor in a program's compartment does, and prints what it finds. */
extern void hosted_report_inside(void);

__END_DECLS

#endif /* _HOSTED_HOSTED_PMAP_H_ */

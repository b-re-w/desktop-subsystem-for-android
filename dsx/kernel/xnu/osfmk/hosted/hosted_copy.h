/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The kernel's copies from and to a program (hosted_copy.c), for x86_64/copyio.c.
 */
#ifndef _HOSTED_HOSTED_COPY_H_
#define _HOSTED_HOSTED_COPY_H_

#include <mach/mach_types.h>
#include <mach/vm_types.h>

__BEGIN_DECLS

/*
 * `map` is the program's, or VM_MAP_NULL when its side of the copy is the kernel's memory too. They
 * return 0, or EFAULT when a page is not there for the use, with what came before it copied.
 */
extern int hosted_copy_in(vm_map_t map, vm_map_offset_t from, void *to, vm_size_t length);
extern int hosted_copy_out(vm_map_t map, void *from, vm_map_offset_t to, vm_size_t length);

/* The same for 4 or 8 bytes at a multiple of that, in one access. */
extern int hosted_word_in(vm_map_t map, vm_map_offset_t from, void *to, vm_size_t length);
extern int hosted_word_out(vm_map_t map, void *from, vm_map_offset_t to, vm_size_t length);

/* Up to a string's end, with it. ENAMETOOLONG when it is not in `length` bytes. */
extern int hosted_copy_string(vm_map_t map, vm_map_offset_t from, char *to, vm_size_t length,
    vm_size_t *copied);

/* Has the kernel's first thread use a program's memory, and prints what came of it. */
extern void hosted_copy_report(void);

__END_DECLS

#endif /* _HOSTED_HOSTED_COPY_H_ */

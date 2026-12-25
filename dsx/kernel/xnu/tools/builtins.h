/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Apple's clang can describe a type to the kernel: its signature (what is in each word of
 * it), a summary of that, and whether two types are alike. The kernel's allocator uses them to
 * keep types apart in its heap, so that memory freed as one type is not found again as another.
 * A clang without them cannot build the kernel.
 *
 * With DSX_XNU_TYPES_NOT_KEPT_APART every type gives the same answer. The kernel builds and
 * runs, the protection is gone, and the kernel says so when it starts. This is for bringing
 * the kernel up on a clang that is there, and for nothing else.
 */
#if DSX_XNU_TYPES_NOT_KEPT_APART && !defined(__ASSEMBLER__)
#define __builtin_xnu_type_signature(...)       ""
#define __builtin_xnu_type_summary(...)         ((1u << 0) | (1u << 2))
#define __builtin_xnu_types_compatible(...)     1
#endif

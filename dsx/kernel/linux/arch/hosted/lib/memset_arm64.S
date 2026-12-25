/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * memset() as the kernel has it for ARM64. Its instruction that clears a line (dc zva) is used where the
 * processor lets a program, and what is only for processors that have an instruction for all of it is
 * left out: it is chosen by writing to the kernel's code, which is the host's own copy of a file here.
 */
#include "../../arm64/lib/memset.S"

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The kernel's own reader of x86-64's instructions: where each part of one is, and how long it
 * is. Its table is made from the kernel's own list of the instructions (Makefile).
 */

#include "../../x86/lib/inat.c"
#include "../../x86/lib/insn.c"

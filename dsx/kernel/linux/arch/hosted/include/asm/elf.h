/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_ELF_H
#define _ASM_HOSTED_ELF_H

/* What a guest process's programs are: ELF files of the host's processor. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/elf_arm64.h>
#else
#include <asm/elf_x86_64.h>
#endif

#endif

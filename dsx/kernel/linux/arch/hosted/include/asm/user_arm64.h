/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * What a debugger and a core file see of an ARM64 process is struct user_pt_regs and struct
 * user_fpsimd_state (uapi/asm/ptrace.h), which asm/elf_arm64.h names: ARM64's Linux has no
 * struct user of its own.
 */

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/* What a debugger and a core file see of a process, as the host's processor has it. */
#ifdef CONFIG_HOSTED_ARM64
#include <asm/user_arm64.h>
#else
#include <asm/user_x86_64.h>
#endif

/* SPDX-License-Identifier: (GPL-2.0-only WITH Linux-syscall-note) OR Apache-2.0 */
/*
 * Fences a program of the guest signals itself, for work that the host's GPU does.
 *
 * The driver of such a GPU in the guest gives out a fence as a sync file as soon as the work is
 * sent, and signals it once it has heard from the host that the work is done and has brought its
 * own copies of the GPU's memory up to date. Each open of /dev/dsa_sync is a timeline of its own:
 *
 * DSA_SYNC_CREATE makes the timeline's next fence. It says the fence's number, from 1 on, and
 * gives a sync file of it, closed on exec.
 *
 * DSA_SYNC_SIGNAL signals every fence up to the one of that number, in their order, with the
 * error, 0 or a negative error number, that its sync file then tells.
 *
 * When nobody has the timeline open any more, as when its program was killed, the fences that are
 * left are signalled with ENOENT, as those of the kernel's own sw_sync are. Who waits for one
 * wakes up as for any other: poll says POLLIN, never POLLERR, and SYNC_IOC_FILE_INFO the error.
 */
#ifndef _UAPI_ASM_HOSTED_FENCE_H
#define _UAPI_ASM_HOSTED_FENCE_H

#include <linux/ioctl.h>
#include <linux/types.h>

struct dsa_sync_create {
	__u64 point;
	__s32 fd;
	__u32 flags;
};

struct dsa_sync_signal {
	__u64 point;
	__s32 error;
	__u32 flags;
};

/* The flags of both are 0. */
#define DSA_SYNC_CREATE _IOWR('D', 0x60, struct dsa_sync_create)
#define DSA_SYNC_SIGNAL _IOW('D', 0x61, struct dsa_sync_signal)

#endif

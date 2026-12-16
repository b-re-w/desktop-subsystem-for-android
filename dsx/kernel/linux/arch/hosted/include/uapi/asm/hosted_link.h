/* SPDX-License-Identifier: (GPL-2.0-only WITH Linux-syscall-note) OR Apache-2.0 */
/*
 * Connections to programs of the host, for a program of the guest.
 *
 * Each such program has a device, /dev/host-<name>, so who may reach it is decided as for any
 * file. A program opens the device and asks it for a connection. What it gets is the file of a
 * connected stream socket, closed on exec, that does what a stream socket does: send, recv,
 * poll, shutdown and the time limits of SOL_SOCKET.
 */
#ifndef _UAPI_ASM_HOSTED_LINK_H
#define _UAPI_ASM_HOSTED_LINK_H

#include <linux/ioctl.h>

/* Returns the file. ECONNREFUSED: the host's program does not answer now. */
#define HOSTED_LINK_CONNECT	_IO('H', 0xd0)

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_GROUPS_H
#define _HOSTED_NET_GROUPS_H

/* Datagrams to many at once (groups.c). What each takes is under the socket's lock. */

#include <linux/net.h>
#include <linux/sockptr.h>
#include <net/sock.h>

struct hosted_group;

/* What a UDP socket has here for that. */
struct hosted_groups {
	struct hosted_group *first;	/* what it is a member of */
	unsigned long said4, said6;	/* what the host was told of HOSTED_SOCKET_GROUPS* */
	bool broadcast;			/* and of HOSTED_SOCKET_BROADCAST */
};

/*
 * An option of the socket that is about groups on the host's networks. `link` is the host's number
 * for its socket, 0 for none yet. -ENOIOCTLCMD: the kernel has it.
 */
int hosted_groups_set(struct sock *sk, struct hosted_groups *groups, unsigned long link, int level,
		      int name, sockptr_t value, unsigned int length);

/*
 * The host has made its socket: it joins what the program joined before. Socket locked, but not all
 * the time (hosted_socket_get).
 */
void hosted_groups_join(struct sock *sk, struct hosted_groups *groups, unsigned long link);

/* What the program set since the host was told last. Before something is sent. */
void hosted_groups_pass(struct sock *sk, struct hosted_groups *groups, unsigned long link);

/* The socket goes. */
void hosted_groups_forget(struct sock *sk, struct hosted_groups *groups);

#endif

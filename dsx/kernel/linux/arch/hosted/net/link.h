/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_LINK_H
#define _HOSTED_NET_LINK_H

/*
 * What a stream socket does whose bytes wait with the host (link.c). `link` is the host's number
 * for the connection.
 */

#include <linux/net.h>
#include <net/sock.h>

#include <asm/host.h>

/*
 * The socket hears of the connection from here on, until hosted_link_leave(). What the host says of an
 * end that was no good one is the socket's error then.
 */
int hosted_link_join(struct sock *sk, unsigned long link);
void hosted_link_leave(unsigned long link);

int hosted_link_send(struct sock *sk, unsigned long link, struct msghdr *msg);
int hosted_link_receive(struct sock *sk, unsigned long link, struct msghdr *msg, size_t size,
			int flags);
__poll_t hosted_link_poll(struct sock *sk, unsigned long link);

/*
 * Sleeps until the connection is in one of `states` or this side was shut down in one of the
 * ways `shut`. Called with the socket locked, which is let go meanwhile. An error when
 * `*timeo` is over or a signal came.
 */
int hosted_link_wait(struct sock *sk, unsigned long link, long *timeo, unsigned long states,
		     int shut);

/*
 * The address `uaddr` as the host has it, when it is for the host to reach: neither one of the
 * guest's own nor one that the kernel has something to say about first (socket.c).
 */
bool hosted_leaves(struct sock *sk, struct sockaddr *uaddr, int length,
		   struct hosted_address *to);

/* The other side's address, and this side's as the host has it, are the socket's from here on. */
void hosted_note_peer(struct sock *sk, const struct hosted_address *to);
void hosted_note_here(struct sock *sk, unsigned long link);

/* Something came for a UDP socket. Called in an interrupt (datagram.c). */
void hosted_datagrams_came(struct sock *sk);

/* The socket's error, negative, and none from then on. */
int hosted_link_error(struct sock *sk, unsigned long link);

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_PACKET_H
#define _HOSTED_NET_PACKET_H

/*
 * What the guest's rules for packets have to say about what goes through sockets of the host's
 * (packet.c).
 */

#include <linux/skbuff.h>
#include <net/sock.h>

#include <asm/host.h>

/*
 * The packet that brings the socket `length` bytes from `peer`, or with `out` takes them there,
 * on the host's network that the socket is on. It has its headers, and room for `room` bytes
 * after them. NULL: there is no memory.
 */
struct sk_buff *hosted_packet(struct sock *sk, const struct hosted_address *peer, bool out,
			      size_t length, size_t room);

/*
 * Asks whether the socket may send `length` bytes to `to`, or may have them from `from`, and
 * has them counted. NULL is the address it is connected to, and no bytes is the beginning of a
 * connection. 0, or the error.
 */
int hosted_packet_sends(struct sock *sk, const struct hosted_address *to, size_t length);
int hosted_packet_comes(struct sock *sk, const struct hosted_address *from, size_t length);

/*
 * Has a whole packet pass the filters' tables on its way to the socket. Called with interrupts'
 * bottom halves off. The packet is gone when it is not 0.
 */
int hosted_packet_enters(struct sock *sk, struct sk_buff *skb);

/*
 * The same for a packet that came to a port of the guest's and that the rules let stay there: they
 * had their first say of it, and may have seen other addresses. It is from `peer` to the socket.
 */
int hosted_packet_stays(struct sock *sk, struct sk_buff *skb, const struct hosted_address *peer);

#endif

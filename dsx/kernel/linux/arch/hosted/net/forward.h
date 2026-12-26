/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_FORWARD_H
#define _HOSTED_NET_FORWARD_H

/*
 * Packets that the guest forwards to other computers (forward.c), and the connections among them
 * (forward_tcp.c).
 */

#include <linux/in6.h>
#include <linux/ip.h>
#include <linux/ipv6.h>
#include <linux/net.h>
#include <linux/refcount.h>
#include <linux/rhashtable-types.h>
#include <linux/skbuff.h>
#include <linux/spinlock.h>
#include <linux/timer.h>
#include <linux/types.h>
#include <linux/workqueue.h>
#include <net/sock.h>

#include <asm/host.h>

/*
 * Whose a packet is: `here` is the side the guest sends for, `there` the other computer. An IPv4
 * address is in the first four bytes, and the rest is 0. An echo request's number is `here_port`.
 */
struct hosted_ends {
	struct in6_addr here;
	struct in6_addr there;
	__be16 here_port;
	__be16 there_port;
	u8 protocol;
	u8 ipv6;
	u16 zero;
};

/*
 * One exchange that goes through a socket of the host's: a TCP connection, or what one address and
 * port sends in datagrams, or with one number in echo requests, to anyone.
 */
struct hosted_flow {
	struct rhash_head node;
	struct hosted_ends key;		/* without `there` where it is to anyone */
	refcount_t users;		/* the table, and each work that is queued */
	struct rcu_head rcu;
	unsigned long over;		/* bit 0: it ended */

	spinlock_t lock;		/* of what is below, up to the works */
	struct sk_buff_head held;	/* what waits for the host's socket */
	unsigned int held_bytes;
	unsigned long link;		/* the host's number, 0 for none */
	bool open;			/* the host's socket is there */
	bool sent;			/* something went over it */
	bool several;			/* to more than one other side */
	struct sk_buff *last;		/* the beginning of a datagram to the only other side */
	struct socket *sock;		/* the guest's end of a TCP connection */
	bool finished, shut;		/* the guest's side sends no more, and the other */
	bool reset;			/* it is broken off, and not ended */

	struct in6_addr whose;		/* who sent the first packet, before it was translated */
	struct work_struct start;	/* gets the host's socket */
	struct work_struct news;	/* looks at what the host has, and what waits for it */
	struct work_struct end;		/* lets everything go */
	struct timer_list idle;
	unsigned long used;		/* when something last went through, in jiffies */
	bool answered;			/* something came back */

	/* For the log of a TCP connection that came to nothing, in ktime_get_ns(). 0: it did not happen. */
	u64 began, asked, made, handed, accepts, taken, out;
	unsigned int first_packets;	/* how many the guest's end was given */
	int error;			/* what the host said */
};

/* How many bytes of a flow wait for the host at most, as for a socket (net.core.wmem_default). */
#define HOSTED_HELD_MOST	(208 * 1024)
/* What of a held datagram was sent, when it is several in one. */
#define HOSTED_SENT_OF(skb)	(*(unsigned int *)(skb)->cb)

static inline unsigned int hosted_head_length(const struct hosted_ends *ends)
{
	return ends->ipv6 ? sizeof(struct ipv6hdr) : sizeof(struct iphdr);
}

/*
 * The flow of that key, which a packet with the ends `ends` began, or a new one that has the packet
 * in `held` and is started: `*skb` is NULL then. NULL when there can be none. Under rcu_read_lock(),
 * as long as the flow is used.
 */
struct hosted_flow *hosted_flow_begin(const struct hosted_ends *key, struct sk_buff **skb);
struct hosted_flow *hosted_flow_find(const struct hosted_ends *key);
/*
 * A new flow for a connection that the host has already, `link`, which is the flow's from here on.
 * NULL: there is none, and the link is still the caller's. The caller holds it, and has it followed by
 * hosted_flow_follow() once it is all there. May sleep.
 */
struct hosted_flow *hosted_flow_take(const struct hosted_ends *key, unsigned long link);
/* The host's news of the flow are looked at from here on. An error when they cannot be. May sleep. */
int hosted_flow_follow(struct hosted_flow *flow);
/* Lets go of a hold on one (`users`). */
void hosted_flow_put(struct hosted_flow *flow);

/* There is news of the connection, which may be one of a flow. Called in an interrupt. */
void hosted_forward_came(unsigned long link);

/* Has the flow's news looked at. In an interrupt too. */
void hosted_flow_look(struct hosted_flow *flow);
/* Nothing goes through the flow any more. In an interrupt too. */
void hosted_flow_end(struct hosted_flow *flow);

/*
 * A packet from the other side comes to the guest's networks, over the host's, or, when it is the
 * computer `itself` that sent it, from the guest's own loopback. Bottom halves off.
 */
void hosted_forward_enters(struct sk_buff *skb, bool ipv6, bool itself);

/*
 * Who came from `from` to a port that the guest's socket `sk` has, as rules are to see it. false: no
 * rule is to be asked. Such a rule may lead on to a container. Under rcu_read_lock().
 */
bool hosted_forward_comes(const struct sock *sk, const struct hosted_address *from, u8 protocol,
			  struct hosted_ends *ends);

/* Whether the guest forwards anything, so that a rule can lead a packet on. */
bool hosted_forwards(bool ipv6);

/*
 * The datagram that came as `ends` says, once the rules for what comes in have seen it. One that they
 * lead on to somewhere else has the way there as its dst, and hosted_forward_goes() has it go. NULL: they
 * took it away, or it is lost. An error: nobody was asked. Bottom halves off.
 */
struct sk_buff *hosted_forward_datagram(const struct hosted_ends *ends, bool itself,
					const void *bytes, unsigned int length);
void hosted_forward_goes(struct sk_buff *skb);

/*
 * Sends the datagrams in the packet, which go together, over the host's socket `link` to `to`.
 * HOSTED_SENT_OF() says how much went before, and 0 at first.
 */
int hosted_forward_send(unsigned long link, struct sk_buff *skb, const struct hosted_address *to);
/* The other side of `ends`, as the host has it. */
struct hosted_address hosted_forward_there(const struct hosted_ends *ends);

/*
 * A container's answer to a datagram that came to a port of the guest's: it leaves by the socket that
 * has the port (datagram.c). All of it lies together, and it is gone afterwards.
 */
void hosted_datagram_answers(struct sk_buff *skb, const struct hosted_ends *ends);

/*
 * Whether a rule of the guest's has a connection from `ends->there` to `ends->here`, one of the guest's own
 * addresses, go on to somewhere else, as the rules of a container's published port do.
 */
bool hosted_forward_leads(const struct hosted_ends *ends, bool itself);

/*
 * A packet from the other side of `ends` to this one, which has `length` bytes after its IP header
 * that are the caller's to write from skb_transport_header() on. `from`: another computer than
 * `there`, or NULL.
 */
struct sk_buff *hosted_forward_answer(const struct hosted_ends *ends, const struct in6_addr *from,
				      u8 protocol, u8 hops, unsigned int length);
/* Has the sum of TCP or UDP, `at` bytes into its header, made where the packet leaves the kernel. */
void hosted_forward_sum(struct sk_buff *skb, bool ipv6, u8 protocol, unsigned int at);

/*
 * Tells the guest's side of `ends` that `error`, one of the kernel's, became of what it sent, as the
 * router would that found out. `sent` is what followed the IP header of that: its first eight bytes.
 */
void hosted_forward_refuse(const struct hosted_ends *ends, int error, const void *sent);

/* TCP (forward_tcp.c). A packet that leaves, whose transport header is there and its own. */
void hosted_tcp_leaves(struct sk_buff *skb, const struct hosted_ends *ends);
/* What takes the guest's ends of connections is there from here on. May sleep. */
int hosted_tcp_ready(void);
/*
 * Somebody came from `from` to a port where the guest's socket `listener` listens, over `link`. Whether
 * a rule has the connection go on to somewhere else: it is no matter of the socket's then, and the
 * link is taken. May sleep.
 */
bool hosted_tcp_takes(struct sock *listener, unsigned long link, const struct hosted_address *from);
/* There is news of a connection, whose link is there. */
void hosted_tcp_news(struct hosted_flow *flow);
/* No socket was had, for this reason (0: nobody was asked). Bottom halves off. */
void hosted_tcp_refused(struct hosted_flow *flow, int error);
/* Lets go of the guest's end. May sleep. */
void hosted_tcp_let_go(struct hosted_flow *flow);

#endif

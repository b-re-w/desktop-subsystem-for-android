// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The connections that leave the guest, among those a program is told of (sock_diag).
 *
 * The kernel finds its TCP connections by the tables it has them in. One that is the host's is
 * in none of them, so it has its place here after the kernel's own: a program that asks for the
 * connections there are is told of it too, and one that may end another's connection can end it.
 * A system ends connections that way which may not go on, when a VPN begins or a program
 * loses the right to a network.
 *
 * The kernel's list is its own code, which it has for itself, and is taken in here as it is.
 */

#include <linux/inet_diag.h>
#include <linux/init.h>
#include <linux/module.h>
#include <linux/sock_diag.h>
#include <linux/tcp.h>
#include <net/inet_sock.h>
#include <net/netlink.h>
#include <net/sock.h>

/* The kernel's own has begun by itself. */
#undef module_init
#define module_init(begin)
#define tcp_diag_init __maybe_unused tcp_diag_init
#include "../../../net/ipv4/tcp_diag.c"
#undef tcp_diag_init

#include "link.h"

/* The place in a list that is told in parts. The kernel's own uses those before it. */
#define PLACE	3

/* The address a socket was bound to says nothing of the one its connection has. */
static void note_here(struct inet_diag_msg *says, const struct sock *sk)
{
	if (sk->sk_family == AF_INET6)
		memcpy(says->id.idiag_src, &inet6_sk(sk)->saddr, sizeof(says->id.idiag_src));
	else
		says->id.idiag_src[0] = READ_ONCE(inet_sk(sk)->inet_saddr);
	says->id.idiag_sport = READ_ONCE(inet_sk(sk)->inet_sport);
}

static bool wanted(struct sock *sk, struct netlink_callback *cb,
		   const struct inet_diag_req_v2 *asks, int state)
{
	return state && (asks->idiag_states & BIT(state)) &&
	       net_eq(sock_net(sk), sock_net(cb->skb->sk)) &&
	       (asks->sdiag_family == AF_UNSPEC || asks->sdiag_family == sk->sk_family) &&
	       (!asks->id.idiag_sport || asks->id.idiag_sport == inet_sk(sk)->inet_sport) &&
	       (!asks->id.idiag_dport || asks->id.idiag_dport == inet_sk(sk)->inet_dport) &&
	       inet_diag_bc_sk(cb->data, sk);
}

static int put(struct sock *sk, struct sk_buff *skb, struct netlink_callback *cb,
	       const struct inet_diag_req_v2 *asks, int state, u16 flags)
{
	bool net_admin = netlink_net_capable(cb->skb, CAP_NET_ADMIN);
	unsigned int at = skb->len;
	struct inet_diag_msg *says;
	int error = inet_sk_diag_fill(sk, NULL, skb, cb, asks, flags, net_admin);

	if (error)
		return error;
	says = nlmsg_data((struct nlmsghdr *)(skb->data + at));
	says->idiag_state = state;
	note_here(says, sk);
	return 0;
}

static void dump(struct sk_buff *skb, struct netlink_callback *cb,
		 const struct inet_diag_req_v2 *asks)
{
	unsigned long link = cb->args[PLACE];
	struct sock *sk;
	int error, state;

	tcp_diag_dump(skb, cb, asks);
	if (skb->len)
		return;
	while ((sk = hosted_link_after(&link))) {
		state = hosted_connection_state(sk);
		error = wanted(sk, cb, asks, state) ?
			put(sk, skb, cb, asks, state, NLM_F_MULTI) : 0;
		sock_put(sk);
		if (error)
			break;
		cb->args[PLACE] = link;
	}
}

/* The host's connection that `asks` names, or NULL. */
static struct sock *find(struct net *net, const struct inet_diag_req_v2 *asks)
{
	size_t length = asks->sdiag_family == AF_INET6 ? sizeof(struct in6_addr) : sizeof(__be32);
	struct inet_diag_msg says;
	unsigned long link = 0;
	struct sock *sk;

	while ((sk = hosted_link_after(&link))) {
		if (hosted_connection_state(sk) && sk->sk_family == asks->sdiag_family &&
		    net_eq(sock_net(sk), net)) {
			inet_diag_msg_common_fill(&says, sk);
			note_here(&says, sk);
			if (says.id.idiag_sport == asks->id.idiag_sport &&
			    says.id.idiag_dport == asks->id.idiag_dport &&
			    !memcmp(says.id.idiag_src, asks->id.idiag_src, length) &&
			    !memcmp(says.id.idiag_dst, asks->id.idiag_dst, length) &&
			    !sock_diag_check_cookie(sk, asks->id.idiag_cookie))
				return sk;
		}
		sock_put(sk);
	}
	return NULL;
}

static int dump_one(struct netlink_callback *cb, const struct inet_diag_req_v2 *asks)
{
	struct net *net = sock_net(cb->skb->sk);
	int error = tcp_diag_dump_one(cb, asks);
	struct sk_buff *skb;
	struct sock *sk;

	if (error != -ENOENT)
		return error;
	sk = find(net, asks);
	if (!sk)
		return -ENOENT;
	skb = nlmsg_new(tcp_diag_get_aux_size(sk, true), GFP_KERNEL);
	error = skb ? put(sk, skb, cb, asks, hosted_connection_state(sk), 0) : -ENOMEM;
	sock_put(sk);
	if (!error)
		return nlmsg_unicast(net->diag_nlsk, skb, NETLINK_CB(cb->skb).portid);
	nlmsg_free(skb);
	return error;
}

#ifdef CONFIG_INET_DIAG_DESTROY
static int destroy(struct sk_buff *question, const struct inet_diag_req_v2 *asks)
{
	int error = tcp_diag_destroy(question, asks);
	struct sock *sk;

	if (error != -ENOENT)
		return error;
	sk = find(sock_net(question->sk), asks);
	if (!sk)
		return -ENOENT;
	error = sock_diag_destroy(sk, ECONNABORTED);
	sock_put(sk);
	return error;
}
#endif

static struct inet_diag_handler both __ro_after_init;

/* After the kernel's own has begun, whose place this takes. */
static int __init diag_start(void)
{
	both = tcp_diag_handler;
	both.dump = dump;
	both.dump_one = dump_one;
#ifdef CONFIG_INET_DIAG_DESTROY
	both.destroy = destroy;
#endif
	inet_diag_unregister(&tcp_diag_handler);
	return inet_diag_register(&both);
}
late_initcall(diag_start);

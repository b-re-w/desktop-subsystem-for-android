// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * TCP connections that leave the guest, and those that come to it from elsewhere.
 *
 * A program asks this kernel for a socket and for a connection as ever, and everything that
 * decides whether it may has its say here: the security policy, the programs of its control
 * group, the rights of its user. A connection to an address that is not the guest's own, and that
 * the guest has no route of its own to, is then one of the host's: the program's host process
 * makes a socket, and the host connects it. The guest has no network device for it and makes no
 * packet, and to the host it is the program that reaches the network. A route of the guest's own is
 * a program's VPN, or a rule that forbids the way.
 *
 * A program that takes a port for others to connect to takes it of the host as well, in its host
 * process, unless it is for the guest alone (127.0.0.1). It so learns at once when a program of
 * the host has the port. It is told of both who connects from within the guest, as the kernel's
 * own TCP has it, and of who connects to the host.
 *
 * Where a rule of the host's says which servers its programs reach at localhost
 * (hosted_host->localhost), the host is also told of one that listens at 127.0.0.1 or ::1 alone. What
 * comes of it is no matter of the program's, which has what it asked for either way.
 *
 * Connections within the guest stay this kernel's own, so a socket is the kernel's until it is
 * connected to somewhere else, and again after it is disconnected. The kernel's TCP takes a
 * socket of the host's for one that is closed (sk_state stays TCP_CLOSE), and so has no timer
 * for it and sends nothing. What state it is in is in `sock->state` and with the host.
 */

#include <linux/bpf-cgroup.h>
#include <linux/cgroup.h>
#include <linux/init.h>
#include <linux/inetdevice.h>
#include <linux/net.h>
#include <linux/sched/signal.h>
#include <linux/security.h>
#include <linux/sockios.h>
#include <linux/splice.h>
#include <linux/tcp.h>
#include <linux/uaccess.h>
#include <net/addrconf.h>
#include <net/fib_rules.h>
#include <net/inet_common.h>
#include <net/inet_hashtables.h>
#include <net/ip.h>
#include <net/ip6_fib.h>
#include <net/ip6_route.h>
#include <net/ip_fib.h>
#include <net/ipv6.h>
#include <net/sock.h>
#include <net/tcp.h>
#include <net/transp_v6.h>

#include <asm/host.h>
#include <asm/ioctls.h>

#include "forward.h"
#include "link.h"
#include "names.h"
#include "network.h"
#include "packet.h"

/* What a TCP socket has here after what the kernel's TCP has of it. */
struct outside {
	unsigned long link;	/* the host's number for the connection, 0 for none */
	unsigned long place;	/* and for the address others connect to */
};

/* The same place whether the socket is one for IPv6 or not: a socket may stop being one. */
#define OUTSIDE_AT	ALIGN(MAX(sizeof(struct tcp_sock), sizeof(struct tcp6_sock)), \
			      __alignof__(struct outside))

static struct proto_ops outside_ops[2];	/* for IPv4 and for IPv6 */
static int (*kernel_init[2])(struct sock *sk);

static struct outside *outside(struct sock *sk)
{
	return (struct outside *)((char *)sk + OUTSIDE_AT);
}

static unsigned long link_of(struct sock *sk)
{
	return READ_ONCE(outside(sk)->link);
}

static unsigned long place_of(struct sock *sk)
{
	return READ_ONCE(outside(sk)->place);
}

/* What the kernel does with such a socket. */
static const struct proto_ops *own(struct socket *sock)
{
	return sock->ops->family == PF_INET6 ? &inet6_stream_ops : &inet_stream_ops;
}

/*
 * Whether datagrams of the socket to a group go out on the host's networks: not when it is bound
 * to a device of the guest's, or sends to groups on one. `number` is the one it goes to, if any.
 */
static bool group_leaves(struct sock *sk, int number, int groups_on)
{
	if (sk->sk_protocol != IPPROTO_UDP)
		return false;
	number = number ?: READ_ONCE(sk->sk_bound_dev_if) ?: groups_on;
	return !number || hosted_network_index(number);
}

/*
 * Whether the guest has nothing to say about the way there. It has when one of its own devices
 * leads there, as a program's VPN does (TUN), or when its rules forbid it, as they do for a program
 * that may reach nothing but through a VPN: the kernel then takes it there, or says no. The host is
 * the way to everywhere else, which the guest has no route for.
 *
 * A rule that says "unreachable" is both. Android's netd ends its rules with one for everything
 * that no network of the guest's own took, and that is the guest having no route. One that picks
 * what it is for (a user, a mark, an interface, an address) forbids the way, and the program is
 * told so as on any Linux. The kernel's own lookup gives the same error for either, so the rules
 * are asked here, and the rule that answered is looked at.
 */
#ifdef CONFIG_FIB_RULES
static bool for_everything(struct fib_rules_ops *rules, struct fib_rule *rule)
{
	/* The rule writes what it picks by address into the header. It has no room for more. */
	struct sk_buff nowhere = {};
	struct fib_rule_hdr picks = {};

	return rule->action == FR_ACT_UNREACHABLE && fib_rule_matchall(rule) &&
	       !rules->fill(rule, &nowhere, &picks) && !picks.dst_len && !picks.src_len &&
	       !picks.tos;
}

/* Whether the rules leave the way to the host: none ends the lookup, or the last one does. */
static bool no_rule_here(struct fib_rules_ops *rules, struct flowi *flow,
			 struct fib_lookup_arg *arg)
{
	bool none;
	int error;

	rcu_read_lock();
	error = fib_rules_lookup(rules, flow, 0, arg);
	none = error == -ESRCH ||
	       (error == -ENETUNREACH && arg->rule && for_everything(rules, arg->rule));
	rcu_read_unlock();
	return none;
}
#endif

bool hosted_rules_leave4(struct net *net, struct flowi4 *flow)
{
#ifdef CONFIG_IP_MULTIPLE_TABLES
	struct fib_result found;
	struct fib_lookup_arg arg = {
		.result = &found,
		.flags = FIB_LOOKUP_NOREF,
	};

	if (READ_ONCE(net->ipv4.fib_has_custom_rules))
		return no_rule_here(net->ipv4.rules_ops, flowi4_to_flowi(flow), &arg);
#endif
	return true;
}

bool hosted_rules_leave6(struct net *net, struct flowi6 *flow)
{
#ifdef CONFIG_IPV6_MULTIPLE_TABLES
	struct fib6_result reached = {};
	int any = 0;
	struct fib_lookup_arg arg = {
		.lookup_ptr = fib6_table_lookup,
		.lookup_data = &any,
		.result = &reached,
		.flags = FIB_LOOKUP_NOREF,
	};

	if (READ_ONCE(net->ipv6.fib6_has_custom_rules))
		return no_rule_here(net->ipv6.fib6_rules_ops, flowi6_to_flowi(flow), &arg);
#endif
	return true;
}

static bool no_way_here(struct sock *sk, const struct hosted_address *to)
{
	struct net *net = sock_net(sk);
	int device = READ_ONCE(sk->sk_bound_dev_if);
	struct dst_entry *way;
	struct fib_result found;
	struct flowi4 v4 = {
		.flowi4_iif = LOOPBACK_IFINDEX,
		.flowi4_mark = READ_ONCE(sk->sk_mark),
		.flowi4_proto = sk->sk_protocol,
		.flowi4_uid = sk_uid(sk),
		.fl4_dport = htons(to->port),
	};
	struct flowi6 v6 = {
		.flowi6_iif = LOOPBACK_IFINDEX,
		.flowi6_mark = READ_ONCE(sk->sk_mark),
		.flowi6_proto = sk->sk_protocol,
		.flowi6_uid = sk_uid(sk),
		.fl6_dport = htons(to->port),
	};
	int error;

	if (device)
		return hosted_network_index(device);
	if (!to->ipv6) {
		memcpy(&v4.daddr, to->bytes, sizeof(v4.daddr));
#ifdef CONFIG_IP_MULTIPLE_TABLES
		if (READ_ONCE(net->ipv4.fib_has_custom_rules))
			return hosted_rules_leave4(net, &v4);
#endif
		return fib_lookup(net, &v4, &found, 0) == -ENETUNREACH;
	}
	memcpy(&v6.daddr, to->bytes, sizeof(v6.daddr));
#ifdef CONFIG_IPV6_MULTIPLE_TABLES
	if (READ_ONCE(net->ipv6.fib6_has_custom_rules))
		return hosted_rules_leave6(net, &v6);
#endif
	way = ip6_route_output(net, sk, &v6);
	error = way->error;
	dst_release(way);
	return error == -ENETUNREACH;
}

/*
 * Whether the guest itself is not at `address`, and it is none that stands for many. The kernel makes
 * the table of its own addresses with the first one, and takes every address for a broadcast before:
 * until then, as while the guest's loopback was never up, none is the guest's.
 */
static bool is_elsewhere(struct net *net, __be32 address)
{
	bool any;

	if (ipv4_is_zeronet(address))
		return false;
	rcu_read_lock();
	any = fib_get_table(net, RT_TABLE_LOCAL);
	rcu_read_unlock();
	return any ? inet_addr_type(net, address) == RTN_UNICAST : !ipv4_is_loopback(address);
}

bool hosted_leaves(struct sock *sk, struct sockaddr *uaddr, int length,
		   struct hosted_address *to)
{
	struct sockaddr_in *v4 = (struct sockaddr_in *)uaddr;
	struct sockaddr_in6 *v6 = (struct sockaddr_in6 *)uaddr;
	struct net *net = sock_net(sk);
	__be32 address;
	int kind, number;

	memset(to, 0, sizeof(*to));
	if (!net_eq(net, &init_net) || length < (int)sizeof(uaddr->sa_family) ||
	    uaddr->sa_family != sk->sk_family)
		return false;
	if (sk->sk_family == PF_INET) {
		if (length < (int)sizeof(*v4))
			return false;
		address = v4->sin_addr.s_addr;
		to->port = ntohs(v4->sin_port);
	} else {
		if (length < SIN6_LEN_RFC2133)
			return false;
		to->port = ntohs(v6->sin6_port);
		kind = ipv6_addr_type(&v6->sin6_addr);
		if (kind != IPV6_ADDR_MAPPED) {
			to->ipv6 = 1;
			memcpy(to->bytes, &v6->sin6_addr, sizeof(v6->sin6_addr));
			if (kind & IPV6_ADDR_MULTICAST) {
				number = length >= (int)sizeof(*v6) ? v6->sin6_scope_id : 0;
				to->scope = hosted_network_index(number);
				return !(kind & IPV6_ADDR_LOOPBACK) &&
				       group_leaves(sk, number,
						    READ_ONCE(inet6_sk(sk)->mcast_oif));
			}
			if (!(kind & IPV6_ADDR_UNICAST) || (kind & IPV6_ADDR_LOOPBACK) ||
			    ipv6_chk_addr(net, &v6->sin6_addr, NULL, 0))
				return false;
			if (!(kind & IPV6_ADDR_LINKLOCAL))
				return no_way_here(sk, to);
			/* On the network that is said, or the socket's own. The host knows its own. */
			number = length >= (int)sizeof(*v6) ? v6->sin6_scope_id : 0;
			if (!number)
				number = READ_ONCE(sk->sk_bound_dev_if);
			to->scope = hosted_network_index(number);
			return !number || to->scope;
		}
		if (ipv6_only_sock(sk))
			return false;
		address = v6->sin6_addr.s6_addr32[3];
	}
	memcpy(to->bytes, &address, sizeof(address));
	if (ipv4_is_multicast(address) || ipv4_is_lbcast(address))
		return group_leaves(sk, 0, READ_ONCE(inet_sk(sk)->mc_index));
	return is_elsewhere(net, address) && no_way_here(sk, to);
}

/*
 * The address the socket is bound to, as the host is to have it. False when it has none that could
 * be the host's too.
 */
static bool address_of(struct sock *sk, struct hosted_address *at)
{
	struct inet_sock *inet = inet_sk(sk);

	memset(at, 0, sizeof(*at));
	at->port = inet->inet_num;
	if (!at->port || !current->thread.guest || !net_eq(sock_net(sk), &init_net) ||
	    sk->sk_bound_dev_if == LOOPBACK_IFINDEX)
		return false;
	if (sk->sk_family == PF_INET6 && !ipv6_addr_v4mapped(&sk->sk_v6_rcv_saddr)) {
		at->ipv6 = 1;
		memcpy(at->bytes, &sk->sk_v6_rcv_saddr, sizeof(at->bytes));
		if (ipv6_addr_type(&sk->sk_v6_rcv_saddr) & IPV6_ADDR_LINKLOCAL)
			at->scope = hosted_network_index(sk->sk_bound_dev_if);
		return true;
	}
	memcpy(at->bytes, &inet->inet_rcv_saddr, sizeof(inet->inet_rcv_saddr));
	return true;
}

bool hosted_is_for_others(struct sock *sk, struct hosted_address *at)
{
	return address_of(sk, at) && !hosted_is_loopback(at);
}

bool hosted_is_at_localhost(struct sock *sk, struct hosted_address *at)
{
	__be32 address;

	if (!hosted_host->localhost || !address_of(sk, at) || !hosted_is_loopback(at))
		return false;
	memcpy(&address, at->bytes, sizeof(address));
	return at->ipv6 || address == htonl(INADDR_LOOPBACK);
}

/*
 * Takes the port the socket has here of the host too, when others are to use it, and with `listens`
 * also when only the host's programs are. Locked, but not all the time (hosted_socket_get).
 */
static int take_place(struct sock *sk, bool listens)
{
	struct hosted_address at;
	long place;
	int error;

	for (;;) {
		if (place_of(sk) || link_of(sk))
			return 0;
		if (!hosted_is_for_others(sk, &at) && !(listens && hosted_is_at_localhost(sk, &at)))
			return 0;
		place = hosted_host->socket_bind(current->thread.guest, &at, ipv6_only_sock(sk));
		if (!hosted_socket_wanted(place))
			break;
		error = hosted_socket_get(sk, place);
		if (error)
			return error;
	}
	if (place < 0)
		return place;
	error = hosted_link_join(sk, place);
	if (error) {
		hosted_host->link_close(place);
		return error;
	}
	WRITE_ONCE(outside(sk)->place, place);
	return 0;
}

static void leave_place(struct sock *sk)
{
	unsigned long place = place_of(sk);

	if (!place)
		return;
	hosted_link_leave(place);
	WRITE_ONCE(outside(sk)->place, 0);
	hosted_host->link_close(place);
}

static unsigned long keepalive_of(const struct sock *sk)
{
	const struct tcp_sock *tcp = tcp_sk(sk);

	return HOSTED_KEEPALIVE(max(keepalive_time_when(tcp) / HZ, 1),
				max(keepalive_intvl_when(tcp) / HZ, 1), keepalive_probes(tcp));
}

/* What a program may have set before the connection was made, and after. */
static void pass_settings(struct sock *sk, unsigned long link)
{
	hosted_host->link_set(link, HOSTED_SOCKET_NODELAY,
			      !!(tcp_sk(sk)->nonagle & TCP_NAGLE_OFF));
	hosted_host->link_set(link, HOSTED_SOCKET_KEEPALIVE,
			      sock_flag(sk, SOCK_KEEPOPEN) ? keepalive_of(sk) : 0);
}

void hosted_note_peer(struct sock *sk, const struct hosted_address *to)
{
	__be32 address;

	inet_sk(sk)->inet_dport = htons(to->port);
	if (to->ipv6) {
		memcpy(&sk->sk_v6_daddr, to->bytes, sizeof(sk->sk_v6_daddr));
		/* The kernel too has a socket that is connected to such an address on one network. */
		if (to->scope && (ipv6_addr_type(&sk->sk_v6_daddr) & IPV6_ADDR_LINKLOCAL))
			WRITE_ONCE(sk->sk_bound_dev_if, hosted_network_number(to->scope));
		return;
	}
	memcpy(&address, to->bytes, sizeof(address));
	inet_sk(sk)->inet_daddr = address;
	if (sk->sk_family == PF_INET6)
		ipv6_addr_set_v4mapped(address, &sk->sk_v6_daddr);
}

void hosted_peer(struct sock *sk, struct hosted_address *to)
{
	memset(to, 0, sizeof(*to));
	to->port = ntohs(inet_sk(sk)->inet_dport);
	if (sk->sk_family == PF_INET6 && !ipv6_addr_v4mapped(&sk->sk_v6_daddr)) {
		to->ipv6 = 1;
		memcpy(to->bytes, &sk->sk_v6_daddr, sizeof(sk->sk_v6_daddr));
	} else {
		memcpy(to->bytes, &inet_sk(sk)->inet_daddr, sizeof(inet_sk(sk)->inet_daddr));
	}
}

/*
 * The address the socket was bound to stays as it is: the kernel finds by it what it
 * has noted of the port.
 */
void hosted_note_here(struct sock *sk, unsigned long link)
{
	struct hosted_address here;
	__be32 address;

	if (hosted_host->socket_here(link, &here))
		return;
	inet_sk(sk)->inet_sport = htons(here.port);
	if (here.ipv6) {
		memcpy(&inet6_sk(sk)->saddr, here.bytes, sizeof(here.bytes));
		return;
	}
	memcpy(&address, here.bytes, sizeof(address));
	inet_sk(sk)->inet_saddr = address;
	if (sk->sk_family == PF_INET6)
		ipv6_addr_set_v4mapped(address, &inet6_sk(sk)->saddr);
}

/* Whether the connection is made. Whoever asks first after it was notes it. Socket locked. */
static bool made(struct socket *sock, unsigned long link)
{
	if (sock->state == SS_CONNECTING && link == link_of(sock->sk) &&
	    (hosted_host->link_state(link) & HOSTED_LINK_MADE)) {
		hosted_note_here(sock->sk, link);
		sock->state = SS_CONNECTED;
	}
	return sock->state == SS_CONNECTED;
}

static void let_go(struct sock *sk)
{
	unsigned long link = link_of(sk);

	if (!link)
		return;
	hosted_link_leave(link);
	WRITE_ONCE(outside(sk)->link, 0);
	if (sock_flag(sk, SOCK_LINGER) && !sk->sk_lingertime)
		hosted_host->link_set(link, HOSTED_SOCKET_RESET, 1);
	hosted_host->link_close(link);
}

/* The socket is one that was never connected. Socket locked. */
static int disconnect(struct socket *sock, int flags)
{
	struct sock *sk = sock->sk;
	int error;

	let_go(sk);
	sk->sk_disconnects++;
	error = sk->sk_prot->disconnect(sk, flags);
	inet_sk(sk)->inet_sport = htons(inet_sk(sk)->inet_num);
	sock->state = error ? SS_DISCONNECTING : SS_UNCONNECTED;
	return error;
}

/* Ends the connection for who may end another's. The program hears of `error`. */
static int outside_abort(struct sock *sk, int error)
{
	unsigned long link;

	/* A program of BPF's finds only the kernel's own, and has it locked. */
	if (has_current_bpf_ctx() || !link_of(sk))
		return tcp_abort(sk, error);
	lock_sock(sk);
	link = link_of(sk);
	if (link) {
		hosted_host->link_set(link, HOSTED_SOCKET_RESET, 1);
		let_go(sk);
		WRITE_ONCE(sk->sk_err, error);
		WRITE_ONCE(sk->sk_shutdown, SHUTDOWN_MASK);
		sk_error_report(sk);
		sk->sk_state_change(sk);
	}
	release_sock(sk);
	return link ? 0 : -ENOENT;
}

/* As hosted_socket_get(), for a socket that is to be connected, which another thread may do first. */
static int get_to_connect(struct socket *sock, long wanted)
{
	struct sock *sk = sock->sk;
	int error = hosted_socket_get(sk, wanted);

	if (error)
		return error;
	return link_of(sk) || sock->state != SS_UNCONNECTED || sk->sk_state != TCP_CLOSE ?
		       -EALREADY : 0;
}

static int begin(struct socket *sock, const struct hosted_address *to)
{
	struct hosted_address from = { .ipv6 = to->ipv6 }, at;
	bool proxy = hosted_is_proxy(to), names = !proxy && to->port == HOSTED_NAMES_PORT;
	struct sock *sk = sock->sk;
	long link;
	int error;

	error = hosted_packet_sends(sk, to, 0);
	/* While it keeps its port, which nobody else is to take meanwhile. */
	if (!error && !proxy && !names)
		error = get_to_connect(sock, -(HOSTED_SOCKET_WANTED +
					       (to->ipv6 ? (long)HOSTED_SOCKET_IPV6 : 0)));
	if (error)
		return error;
	/* A port the program has is the one the other side is to see. */
	if (place_of(sk) || (sk->sk_userlocks & SOCK_BINDPORT_LOCK))
		from.port = inet_sk(sk)->inet_num;
	/* And so is the address. */
	if (from.port && hosted_is_for_others(sk, &at) && at.ipv6 == to->ipv6)
		from = at;
	leave_place(sk);
	for (;;) {
		if (proxy)
			link = hosted_proxy_open(sk);
		else if (names)
			link = hosted_names_open(sk, false);
		else
			link = hosted_host->socket_connect(current->thread.guest,
							   from.port ? &from : NULL, to);
		if (!hosted_socket_wanted(link))
			break;
		error = get_to_connect(sock, link);
		if (error)
			return error;
	}
	if (link < 0)
		return link;
	error = hosted_link_join(sk, link);
	if (error) {
		hosted_host->link_close(link);
		return error;
	}
	WRITE_ONCE(outside(sk)->link, link);
	hosted_note_peer(sk, to);
	pass_settings(sk, link);
	sock->state = SS_CONNECTING;
	return 0;
}

/* Waits for the connection that is being made. `busy` is the error when it takes longer. */
static int await(struct socket *sock, int flags, int busy)
{
	struct sock *sk = sock->sk;
	unsigned long link = link_of(sk);
	long timeo = sock_sndtimeo(sk, flags & O_NONBLOCK);
	int error;

	error = hosted_link_wait(sk, link, &timeo, HOSTED_LINK_MADE | HOSTED_LINK_ENDED,
				 SHUTDOWN_MASK);
	if (error)
		return error == -EAGAIN ? busy : error;
	/* Another thread may have disconnected the socket meanwhile, or somebody ended it. */
	if (link != link_of(sk))
		return sock_error(sk) ?: -EPIPE;
	if (made(sock, link))
		return 0;
	error = hosted_link_error(sk, link) ?: -ECONNABORTED;
	disconnect(sock, flags);
	return error;
}

/* Whether the host has who is at `uaddr`, whose address is `to` then. */
static bool is_outside(struct sock *sk, struct sockaddr *uaddr, int length,
		       struct hosted_address *to)
{
	return hosted_leaves(sk, uaddr, length, to) ||
	       hosted_asks_names(sk, uaddr, length, false, to) ||
	       hosted_asks_proxy(sk, uaddr, length, to);
}

static int connect_locked(struct socket *sock, struct sockaddr *uaddr, int length, int flags)
{
	struct sock *sk = sock->sk;
	struct hosted_address to;
	int error;

	if (link_of(sk)) {
		if (length < (int)sizeof(uaddr->sa_family))
			return -EINVAL;
		if (uaddr->sa_family == AF_UNSPEC)
			return disconnect(sock, flags);
		if (made(sock, link_of(sk)))
			return -EISCONN;
		return sock->state == SS_CONNECTING ? await(sock, flags, -EALREADY) : -EINVAL;
	}
	/* Nobody connects to it any more. Its port is the host's again when it listens anew. */
	if (length >= (int)sizeof(uaddr->sa_family) && uaddr->sa_family == AF_UNSPEC)
		leave_place(sk);
	/* Nothing of the host's is the kernel's own threads', which have no host process. */
	if (sock->state != SS_UNCONNECTED || sk->sk_state != TCP_CLOSE ||
	    !current->thread.guest || !is_outside(sk, uaddr, length, &to))
		return __inet_stream_connect(sock, uaddr, length, flags, 0);
	if (BPF_CGROUP_PRE_CONNECT_ENABLED(sk)) {
		error = sk->sk_prot->pre_connect(sk, uaddr, length);
		if (error)
			return error;
		/* Such a program may send it elsewhere, but not back into the guest. */
		if (!is_outside(sk, uaddr, length, &to))
			return -EADDRNOTAVAIL;
	}
	error = begin(sock, &to);
	return error ?: await(sock, flags, -EINPROGRESS);
}

static int outside_connect(struct socket *sock, struct sockaddr *uaddr, int length, int flags)
{
	int error;

	lock_sock(sock->sk);
	error = connect_locked(sock, uaddr, length, flags);
	release_sock(sock->sk);
	return error;
}

void hosted_unbind(struct sock *sk)
{
	inet_reset_saddr(sk);
	inet_sk(sk)->inet_sport = 0;
	sk->sk_userlocks &= ~(SOCK_BINDADDR_LOCK | SOCK_BINDPORT_LOCK);
}

/* The socket has no port of the kernel's any more, as before it was bound. Locked. */
static void unbind(struct sock *sk)
{
	inet_put_port(sk);
	hosted_unbind(sk);
}

/*
 * The kernel has its say first: whether the program may have the port, and whether another of
 * the guest has it. A port the kernel chose may be one that the host has given away, and then
 * it chooses another.
 */
static int outside_bind(struct socket *sock, struct sockaddr *uaddr, int length)
{
	struct sock *sk = sock->sk;
	int error, tries = HOSTED_PORTS_TRIED;

	if (link_of(sk))
		return -EINVAL;
	do {
		error = hosted_network_bind(sock, own(sock), uaddr, length);
		if (error)
			return error;
		lock_sock(sk);
		if (sk->sk_state == TCP_CLOSE) {
			error = take_place(sk, false);
			if (error && sk->sk_state == TCP_CLOSE && !link_of(sk) && !place_of(sk))
				unbind(sk);
		}
		release_sock(sk);
		/* The port is at the same place in an address for IPv6. */
	} while (error == -EADDRINUSE &&
		 !((struct sockaddr_in *)uaddr)->sin_port && --tries);
	return error;
}

/*
 * A program is known by the control group right below the root that it is in, which it cannot leave from
 * within a namespace of control groups, and by its name.
 */
void hosted_say_program(struct sock *sk, unsigned long place)
{
	char program[TASK_COMM_LEN], group[NAME_MAX + 1] = "";
#ifdef CONFIG_CGROUPS
	struct cgroup *below;

	rcu_read_lock();
	below = cgroup_ancestor(task_dfl_cgroup(current), 1);
	if (below)
		cgroup_name(below, group, sizeof(group));
	rcu_read_unlock();
#endif
	get_task_comm(program, current->group_leader);
	hosted_host->socket_user(place, from_kuid(&init_user_ns, sk_uid(sk)));
	hosted_host->socket_program(place, group, strlen(group), program, strlen(program));
}

/* The kernel chooses the port when the program has not. Locked. */
static int place_to_listen(struct sock *sk, int backlog)
{
	struct hosted_address at;
	int error, tries = HOSTED_PORTS_TRIED;
	bool chosen;

	do {
		chosen = !inet_sk(sk)->inet_num;
		if (chosen && sk->sk_prot->get_port(sk, 0))
			return -EADDRINUSE;
		error = take_place(sk, true);
		if (error && chosen && !link_of(sk) && !place_of(sk))
			unbind(sk);
	} while (error == -EADDRINUSE && chosen && --tries);
	/* That the host's programs do not reach it is no news to one that is for the guest alone. */
	if (error && hosted_is_at_localhost(sk, &at))
		return 0;
	while (!error && place_of(sk)) {
		hosted_say_program(sk, place_of(sk));
		error = hosted_host->socket_listen(current->thread.guest, place_of(sk), backlog);
		if (!hosted_socket_wanted(error)) {
			if (!error || !hosted_is_at_localhost(sk, &at))
				return error;
			leave_place(sk);
			return 0;
		}
		error = hosted_socket_get(sk, error);
	}
	/* Another thread may have connected it meanwhile. */
	return error ?: link_of(sk) ? -EINVAL : 0;
}

static int outside_listen(struct socket *sock, int backlog)
{
	struct hosted_address at;
	struct sock *sk = sock->sk;
	int error = 0;

	if (link_of(sk))
		return -EINVAL;
	lock_sock(sk);
	if (sock->state == SS_UNCONNECTED && (sk->sk_state == TCP_CLOSE || place_of(sk)))
		error = place_to_listen(sk, backlog);
	release_sock(sk);
	if (error)
		return error;
	error = own(sock)->listen(sock, backlog);
	if (error) {
		lock_sock(sk);
		/* Nobody of the host is to come to one that nobody of the guest comes to. */
		if (sk->sk_state == TCP_CLOSE && hosted_is_at_localhost(sk, &at))
			leave_place(sk);
		release_sock(sk);
	}
	return error;
}

/* What a connection has of the socket it came to, as the kernel's own TCP gives it. */
static void take_after(struct sock *sk, const struct sock *from)
{
	sk->sk_sndtimeo = from->sk_sndtimeo;
	sk->sk_rcvtimeo = from->sk_rcvtimeo;
	sk->sk_rcvlowat = from->sk_rcvlowat;
	sk->sk_lingertime = from->sk_lingertime;
	sk->sk_priority = from->sk_priority;
	sk->sk_mark = from->sk_mark;
	sk->sk_reuse = from->sk_reuse;
	sock_valbool_flag(sk, SOCK_LINGER, sock_flag(from, SOCK_LINGER));
	sock_valbool_flag(sk, SOCK_KEEPOPEN, sock_flag(from, SOCK_KEEPOPEN));
	tcp_sk(sk)->nonagle = tcp_sk(from)->nonagle;
	tcp_sk(sk)->keepalive_time = tcp_sk(from)->keepalive_time;
	tcp_sk(sk)->keepalive_intvl = tcp_sk(from)->keepalive_intvl;
	tcp_sk(sk)->keepalive_probes = tcp_sk(from)->keepalive_probes;
	security_sk_clone(from, sk);
}

/* Has `newsock` be the host's connection `link`, which came to `sock` from `from`. */
static int welcome(struct socket *sock, struct socket *newsock, unsigned long link,
		   const struct hosted_address *from)
{
	struct socket *made;
	struct sock *sk;
	int error;

	/* Nobody is asked whether the program may have one: it may take what comes. */
	error = sock_create_kern(sock_net(sock->sk), sock->sk->sk_family, SOCK_STREAM,
				 IPPROTO_TCP, &made);
	if (error)
		return error;
	sk = made->sk;
	error = hosted_link_join(sk, link);
	if (error) {
		sock_release(made);
		return error;
	}
	lock_sock(sk);
	sk->sk_kern_sock = 0;
	take_after(sk, sock->sk);
	sock_graft(sk, newsock);
	made->sk = NULL;
	WRITE_ONCE(outside(sk)->link, link);
	hosted_note_peer(sk, from);
	hosted_note_here(sk, link);
	pass_settings(sk, link);
	newsock->state = SS_CONNECTED;
	release_sock(sk);
	sock_release(made);
	return 0;
}

/* Whoever came to the host first. -EAGAIN when nobody is there. */
static int accept_outside(struct socket *sock, struct socket *newsock)
{
	struct hosted_address from;
	unsigned long place;
	long link;
	int error;

	do {
		/* Another thread may stop listening meanwhile. */
		lock_sock(sock->sk);
		place = place_of(sock->sk);
		link = place ? hosted_host->socket_accept(current->thread.guest, place, &from) :
			       -EAGAIN;
		release_sock(sock->sk);
		if (hosted_socket_wanted(link)) {
			error = hosted_socket_get(NULL, link);
			if (error)
				return error;
			link = -ECONNABORTED;
			continue;
		}
		/* Who comes to a port that a rule leads on from is not for the program that has it. */
		if (link >= 0 && hosted_tcp_takes(sock->sk, link, &from)) {
			link = -ECONNABORTED;
			continue;
		}
		/* Who may not come is nobody's news, as who left again is. */
		if (link >= 0 && hosted_packet_comes(sock->sk, &from, 0)) {
			hosted_host->link_close(link);
			link = -ECONNABORTED;
		}
	} while (link == -ECONNABORTED);
	if (link < 0)
		return link;
	error = welcome(sock, newsock, link, &from);
	if (error)
		hosted_host->link_close(link);
	return error;
}

static int outside_accept(struct socket *sock, struct socket *newsock,
			  struct proto_accept_arg *arg)
{
	DEFINE_WAIT_FUNC(wait, woken_wake_function);
	struct sock *sk = sock->sk;
	struct proto_accept_arg at_once;
	long timeo;
	int error;

	if (!place_of(sk) || !current->thread.guest)
		return own(sock)->accept(sock, newsock, arg);
	timeo = sock_rcvtimeo(sk, arg->flags & O_NONBLOCK);
	/* One of those who wait is woken for each who comes, to either. */
	add_wait_queue_exclusive(sk_sleep(sk), &wait);
	for (;;) {
		at_once = *arg;
		at_once.flags |= O_NONBLOCK;
		error = own(sock)->accept(sock, newsock, &at_once);
		if (error == -EAGAIN)
			error = accept_outside(sock, newsock);
		if (error != -EAGAIN || !timeo)
			break;
		if (signal_pending(current)) {
			error = sock_intr_errno(timeo);
			break;
		}
		timeo = wait_woken(&wait, TASK_INTERRUPTIBLE, timeo);
	}
	remove_wait_queue(sk_sleep(sk), &wait);
	arg->is_empty = -1;	/* it is not known whether another waits */
	return error;
}

static int outside_release(struct socket *sock)
{
	struct sock *sk = sock->sk;

	if (sk && (link_of(sk) || place_of(sk))) {
		lock_sock(sk);
		let_go(sk);
		leave_place(sk);
		release_sock(sk);
	}
	return own(sock)->release(sock);
}

static int outside_getname(struct socket *sock, struct sockaddr *uaddr, int peer)
{
	struct sock *sk = sock->sk;
	bool connected;

	if (!link_of(sk))
		return own(sock)->getname(sock, uaddr, peer);
	lock_sock(sk);
	connected = made(sock, link_of(sk));
	release_sock(sk);
	if (peer && !connected)
		return -ENOTCONN;
	/* 2 asks for the address whatever state the kernel's TCP has the socket in. */
	return own(sock)->getname(sock, uaddr, peer ? 2 : 0);
}

static __poll_t outside_poll(struct file *file, struct socket *sock, poll_table *wait)
{
	unsigned long link = link_of(sock->sk), place = place_of(sock->sk);
	__poll_t mask;

	if (!link) {
		mask = own(sock)->poll(file, sock, wait);
		/* Asked after it was said that the program waits for the socket. */
		if (place && (hosted_host->link_state(place) & HOSTED_LINK_BYTES))
			mask |= EPOLLIN | EPOLLRDNORM;
		return mask;
	}
	sock_poll_wait(file, sock, wait);
	return hosted_link_poll(sock->sk, link);
}

static int outside_ioctl(struct socket *sock, unsigned int cmd, unsigned long arg)
{
	unsigned long link = link_of(sock->sk), came, waits;
	int __user *to = (int __user *)arg;
	int error;

	if (link) {
		hosted_host->link_counts(link, &came, &waits);
		switch (cmd) {
		case SIOCINQ:
			return put_user((int)came, to);
		case SIOCOUTQ:
		case SIOCOUTQNSD:
			return put_user((int)waits, to);
		}
	}
	error = hosted_network_ioctl(sock, cmd, arg);
	return error != -ENOIOCTLCMD ? error : own(sock)->ioctl(sock, cmd, arg);
}

static int outside_shutdown(struct socket *sock, int how)
{
	struct sock *sk = sock->sk;
	unsigned long link;
	int error = 0;

	if (!link_of(sk)) {
		error = own(sock)->shutdown(sock, how);
		lock_sock(sk);
		/* That ends the listening, when it is receiving that is shut. */
		if (sk->sk_state == TCP_CLOSE)
			leave_place(sk);
		release_sock(sk);
		return error;
	}
	if (how < SHUT_RD || how > SHUT_RDWR)
		return -EINVAL;
	lock_sock(sk);
	link = link_of(sk);
	if (!link) {
		error = -ENOTCONN;
	} else if (!made(sock, link)) {
		error = disconnect(sock, O_NONBLOCK);
	} else {
		WRITE_ONCE(sk->sk_shutdown, sk->sk_shutdown | (how + 1));
		if (sk->sk_shutdown & SEND_SHUTDOWN)
			hosted_host->link_finish(link);
		sk->sk_state_change(sk);
	}
	release_sock(sk);
	return error;
}

static int outside_setsockopt(struct socket *sock, int level, int name, sockptr_t value,
			      unsigned int length)
{
	struct sock *sk = sock->sk;
	int error = own(sock)->setsockopt(sock, level, name, value, length);

	if (!error && level == SOL_TCP && link_of(sk)) {
		lock_sock(sk);
		if (link_of(sk))
			pass_settings(sk, link_of(sk));
		release_sock(sk);
	}
	return error;
}

int hosted_connection_state(struct sock *sk)
{
	unsigned long link = link_of(sk), state;

	if (!link)
		return 0;
	state = hosted_host->link_state(link);
	if (state & HOSTED_LINK_BROKEN)
		return TCP_CLOSE;
	if (!(state & HOSTED_LINK_MADE))
		return TCP_SYN_SENT;
	if (READ_ONCE(sk->sk_shutdown) & SEND_SHUTDOWN)
		return state & HOSTED_LINK_ENDED ? TCP_CLOSE : TCP_FIN_WAIT2;
	return state & HOSTED_LINK_ENDED ? TCP_CLOSE_WAIT : TCP_ESTABLISHED;
}

/* The kernel would say of every one that it is closed. */
static int outside_getsockopt(struct socket *sock, int level, int name, char __user *value,
			      int __user *length)
{
	int state = hosted_connection_state(sock->sk);
	int error = own(sock)->getsockopt(sock, level, name, value, length);
	int given;

	if (error || !state || level != SOL_TCP || name != TCP_INFO)
		return error;
	if (get_user(given, length))
		return -EFAULT;
	if (given < 1)
		return 0;
	BUILD_BUG_ON(offsetofend(struct tcp_info, tcpi_state) != 1);
	return put_user((u8)state, (u8 __user *)value);
}

static int outside_sendmsg(struct socket *sock, struct msghdr *msg, size_t size)
{
	struct sock *sk = sock->sk;
	struct hosted_address to;
	int error = 0;

	if (!link_of(sk)) {
		/* To connect and send in one: the host's sockets are connected first. */
		if ((msg->msg_flags & MSG_FASTOPEN) && msg->msg_name &&
		    hosted_leaves(sk, msg->msg_name, msg->msg_namelen, &to))
			return -EOPNOTSUPP;
		return own(sock)->sendmsg(sock, msg, size);
	}
	lock_sock(sk);
	if (link_of(sk) && !made(sock, link_of(sk)))
		error = await(sock, msg->msg_flags & MSG_DONTWAIT ? O_NONBLOCK : 0, -EAGAIN);
	release_sock(sk);
	return error ?: hosted_link_send(sk, link_of(sk), msg);
}

static int outside_recvmsg(struct socket *sock, struct msghdr *msg, size_t size, int flags)
{
	unsigned long link = link_of(sock->sk);

	if (!link || (flags & MSG_ERRQUEUE))
		return own(sock)->recvmsg(sock, msg, size, flags);
	msg->msg_namelen = 0;
	return hosted_link_receive(sock->sk, link, msg, size, flags);
}

static ssize_t outside_splice_read(struct socket *sock, loff_t *at, struct pipe_inode_info *pipe,
				   size_t length, unsigned int flags)
{
	if (!link_of(sock->sk))
		return own(sock)->splice_read(sock, at, pipe, length, flags);
	return copy_splice_read(sock->file, at, pipe, length, flags);
}

static void outside_splice_eof(struct socket *sock)
{
	if (!link_of(sock->sk))
		own(sock)->splice_eof(sock);
}

static int outside_mmap(struct file *file, struct socket *sock, struct vm_area_struct *vma)
{
	return link_of(sock->sk) ? -ENODEV : own(sock)->mmap(file, sock, vma);
}

/* SO_KEEPALIVE, which the kernel sets without asking the socket's own functions. */
static void outside_keepalive(struct sock *sk, int on)
{
	if (link_of(sk))
		hosted_host->link_set(link_of(sk), HOSTED_SOCKET_KEEPALIVE,
				      on ? keepalive_of(sk) : 0);
	else
		tcp_set_keepalive(sk, on);
}

static int init_v4(struct sock *sk)
{
	if (sk->sk_socket)
		sk->sk_socket->ops = &outside_ops[0];
	return kernel_init[0](sk);
}

static int init_v6(struct sock *sk)
{
	if (sk->sk_socket)
		sk->sk_socket->ops = &outside_ops[1];
	return kernel_init[1](sk);
}

static void __init take(int which, struct proto *proto, const struct proto_ops *ops,
			int (*init)(struct sock *sk))
{
	struct proto_ops *made = &outside_ops[which];

	*made = *ops;
	made->release = outside_release;
	made->bind = outside_bind;
	made->connect = outside_connect;
	made->listen = outside_listen;
	made->accept = outside_accept;
	made->getname = outside_getname;
	made->poll = outside_poll;
	made->ioctl = outside_ioctl;
	made->shutdown = outside_shutdown;
	made->setsockopt = outside_setsockopt;
	made->getsockopt = outside_getsockopt;
	made->sendmsg = outside_sendmsg;
	made->recvmsg = outside_recvmsg;
	made->splice_read = outside_splice_read;
	made->splice_eof = outside_splice_eof;
	made->mmap = outside_mmap;
	kernel_init[which] = proto->init;
	proto->init = init;
	proto->keepalive = outside_keepalive;
	proto->diag_destroy = outside_abort;
	proto->obj_size = OUTSIDE_AT + sizeof(struct outside);
}

/* Before the kernel makes room for sockets by what is said here. */
static int __init outside_start(void)
{
	take(0, &tcp_prot, &inet_stream_ops, init_v4);
	take(1, &tcpv6_prot, &inet6_stream_ops, init_v6);
	return 0;
}
core_initcall(outside_start);

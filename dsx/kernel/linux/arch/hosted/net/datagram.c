// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Datagrams that leave the guest.
 *
 * A program's UDP socket is this kernel's, and reaches the guest's own addresses as ever. When
 * it takes an address that others may send to, or the first time it is to reach another computer,
 * the program's host process makes a socket of the host's beside it, and what goes to other
 * computers goes through that one, after this kernel's policies had their say. What comes from them is put into the kernel's own socket as if a
 * device had brought it, so whoever reads the socket finds everything in one place, with the
 * kernel's limits and the filters a program or a policy set.
 *
 * A rule may lead who comes to a port on to somewhere else, as Docker's does for a port that a
 * container published. Such a datagram is no matter of the socket's: it goes on as a packet
 * (forward.c), and what is answered goes out by the host's socket that it came to.
 *
 * The host interrupts when something came. It is taken after the interrupt, until there is no
 * more or other sockets had to wait long enough.
 *
 * Where a rule of the host's says which servers its programs reach at localhost (hosted_host->localhost),
 * the host is told of each socket whose program chose the port, as of one that listens for connections
 * (socket.c), also when it is at 127.0.0.1 or ::1 alone.
 */

#include <linux/bpf-cgroup.h>
#include <linux/filter.h>
#include <linux/init.h>
#include <linux/llist.h>
#include <linux/mm.h>
#include <linux/net.h>
#include <linux/netdevice.h>
#include <linux/skbuff.h>
#include <linux/udp.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>
#include <net/inet_common.h>
#include <net/ipv6.h>
#include <net/sock.h>
#include <net/transp_v6.h>
#include <net/udp.h>

#include <asm/host.h>

#include "forward.h"
#include "groups.h"
#include "link.h"
#include "names.h"
#include "network.h"
#include "packet.h"

/* The longest datagram there is, and how many one socket has at a time. */
#define LONGEST		65535
#define AT_A_TIME	64

/* What a UDP socket has here after what the kernel's UDP has of it. */
struct beside {
	unsigned long link;	/* the host's number for its socket, 0 for none */
	bool connected;		/* to somewhere outside */
	bool whole;		/* what the host was told of HOSTED_SOCKET_WHOLE */
	struct hosted_groups groups;
	struct xarray itself;	/* heard from at this computer's loopback (note_loopback()) */
	struct sk_buff_head held;	/* answers to them and others that wait for the host */
	unsigned int held_bytes;
	unsigned long listed;	/* bit 0: it is in `came` */
	struct llist_node node;
	struct sock *sk;
};

#define BESIDE_AT	ALIGN(MAX(sizeof(struct udp_sock), sizeof(struct udp6_sock)), \
			      __alignof__(struct beside))

static struct proto_ops datagram_ops[2];	/* for IPv4 and for IPv6 */
static int (*kernel_init[2])(struct sock *sk);
static void (*kernel_destruct[2])(struct sock *sk);

/* The sockets something came for, and room for one datagram, which one work at a time uses. */
static LLIST_HEAD(came);
static void *room;

static struct beside *beside(struct sock *sk)
{
	return (struct beside *)((char *)sk + BESIDE_AT);
}

static unsigned long link_of(struct sock *sk)
{
	return READ_ONCE(beside(sk)->link);
}

/* What the kernel does with such a socket. */
static const struct proto_ops *own(struct socket *sock)
{
	return sock->ops->family == PF_INET6 ? &inet6_dgram_ops : &inet_dgram_ops;
}

/*
 * The datagram as the kernel has it from a device, less what a device would check. `skb` is it when the
 * rules have seen it, and NULL before.
 */
static struct sk_buff *as_packet(struct sock *sk, const struct hosted_address *from,
				 struct sk_buff *skb, const void *bytes, int length)
{
	if (skb) {
		if (hosted_packet_stays(sk, skb, from))
			return NULL;
	} else {
		skb = hosted_packet(sk, from, false, length, length);
		if (!skb)
			return NULL;
		skb_put_data(skb, bytes, length);
		if (hosted_packet_enters(sk, skb))
			return NULL;
	}
	/* Whoever reads it is told the network of an address that needs one. */
	if (from->ipv6)
		IP6CB(skb)->iif = hosted_network_number(from->scope);
	if (!skb->dev)
		skb->dev = init_net.loopback_dev;
	skb->skb_iif = skb->dev->ifindex;
	skb->tstamp = ktime_get_real();
	__skb_pull(skb, skb_transport_offset(skb));
	UDP_SKB_CB(skb)->cscov = sizeof(struct udphdr) + length;
	return skb;
}

static void put(struct sock *sk, const struct hosted_address *from, struct sk_buff *skb,
		const void *bytes, int length)
{
	enum skb_drop_reason reason;

	skb = as_packet(sk, from, skb, bytes, length);
	if (!skb || sk_filter_trim_cap(sk, skb, sizeof(struct udphdr), &reason)) {
		udp_drops_inc(sk);
		kfree_skb(skb);
		return;
	}
	udp_csum_pull_header(skb);
	if (__udp_enqueue_schedule_skb(sk, skb))
		kfree_skb(skb);
}

void hosted_datagram_put(struct sock *sk, const struct hosted_address *from, const void *bytes,
			 int length)
{
	put(sk, from, NULL, bytes, length);
}

/* Whether the address is the one that this computer's own programs have for a container. */
static bool is_own(const void *address, bool ipv6)
{
	struct in6_addr own;

	return hosted_network_address(&own, ipv6) &&
	       !memcmp(&own, address, ipv6 ? sizeof(own) : sizeof(__be32));
}

/* Where in `itself` a program with that port is, for IPv4 and for IPv6. */
static unsigned long place_of(u16 port, bool ipv6)
{
	return port | (ipv6 ? 1UL << 16 : 0);
}

/* What is kept there of the loopback's address `at`. */
static void *at_loopback(const struct hosted_address *at)
{
	__be32 v4;

	memcpy(&v4, at->bytes, sizeof(v4));
	return xa_mk_value(at->ipv6 ? 1 : ntohl(v4));
}

/*
 * A program of this computer comes from its loopback, which the guest has one of its own of, and a
 * container knows it by the computer's own address. So it is kept which ports there are the
 * loopback's, and at which address of that, for the answers. Another program may have the same port at
 * the computer's own address: the last that came has a container's answers. Whether it is known.
 */
static bool note_loopback(struct sock *sk, const struct hosted_address *from, bool itself)
{
	struct xarray *ports = &beside(sk)->itself;
	unsigned long at = place_of(from->port, from->ipv6);
	void *is;

	if (itself) {
		is = at_loopback(from);
		return xa_load(ports, at) == is ||
		       !xa_is_err(xa_store_bh(ports, at, is, GFP_ATOMIC | __GFP_NOWARN));
	}
	if (!xa_empty(ports) && xa_load(ports, at) && is_own(from->bytes, from->ipv6))
		xa_erase_bh(ports, at);
	return true;
}

/* The other side of an answer, which may be a program at this computer's loopback. */
static struct hosted_address other_side(struct sock *sk, const struct hosted_ends *ends)
{
	struct hosted_address to = hosted_forward_there(ends);
	void *is;

	if (xa_empty(&beside(sk)->itself) || !is_own(to.bytes, to.ipv6))
		return to;
	is = xa_load(&beside(sk)->itself, place_of(to.port, to.ipv6));
	if (!is)
		return to;
	if (to.ipv6)
		memcpy(to.bytes, &in6addr_loopback, sizeof(in6addr_loopback));
	else
		*(__be32 *)to.bytes = htonl(xa_to_value(is));
	return to;
}

/*
 * Whether a rule leads the datagram on, or takes it away: then it is no matter of the socket's. One that
 * stays is in `skb` when the rules have seen it. Under rcu_read_lock(), with bottom halves off as from a
 * device.
 */
static bool goes_on(struct sock *sk, const struct hosted_address *from, struct sk_buff **skb,
		    int length)
{
	bool itself = hosted_is_loopback(from);
	struct hosted_ends ends;
	struct sk_buff *it;

	if (!hosted_forward_comes(sk, from, IPPROTO_UDP, &ends))
		return false;
	it = hosted_forward_datagram(&ends, itself, room, length);
	if (IS_ERR(it))
		return false;
	if (it && !skb_dst(it)) {
		*skb = it;
		return false;
	}
	if (it && note_loopback(sk, from, itself))
		hosted_forward_goes(it);
	else
		kfree_skb(it);
	return true;
}

/*
 * What came from outside. The rules that may lead it on see it first, when the guest forwards at all. A
 * socket whose program did not say its port has none that a rule could know.
 */
static void comes(struct sock *sk, const struct hosted_address *from, int length)
{
	struct sk_buff *skb = NULL;
	bool gone = false;

	if (hosted_forwards(from->ipv6) && !READ_ONCE(beside(sk)->connected) &&
	    (READ_ONCE(sk->sk_userlocks) & SOCK_BINDPORT_LOCK)) {
		local_bh_disable();
		rcu_read_lock();
		gone = goes_on(sk, from, &skb, length);
		rcu_read_unlock();
		local_bh_enable();
	}
	if (gone)
		return;
	/* Without room for it the program has no answer, as when that is lost on the way. */
	if (hosted_is_loopback(from))
		note_loopback(sk, from, true);
	put(sk, from, skb, room, length);
}

/* The socket that has the port an answer is from. Under rcu_read_lock(). */
static struct sock *with_port(const struct hosted_ends *ends)
{
	struct udp_table *table = init_net.ipv4.udp_table;

#if IS_ENABLED(CONFIG_IPV6)
	if (ends->ipv6)
		return __udp6_lib_lookup(&init_net, &ends->there, ends->there_port, &ends->here,
					 ends->here_port, 0, 0, table, NULL);
#endif
	return __udp4_lib_lookup(&init_net, ends->there.s6_addr32[0], ends->there_port,
				 ends->here.s6_addr32[0], ends->here_port, 0, 0, table, NULL);
}

/*
 * Whether `to` is a program at this computer's loopback that the socket heard from, and none of the
 * guest's at its own: one of those that has the same port is who the guest's programs mean.
 */
static bool was_heard(struct sock *sk, const struct hosted_address *to)
{
	struct hosted_ends ends = {
		.here_port = htons(to->port),
		.there_port = inet_sk(sk)->inet_sport,
		.ipv6 = to->ipv6,
	};
	struct sock *found;

	if (xa_empty(&beside(sk)->itself) || !hosted_is_loopback(to) ||
	    xa_load(&beside(sk)->itself, place_of(to->port, to->ipv6)) != at_loopback(to))
		return false;
	memcpy(&ends.here, to->bytes, sizeof(ends.here));
	if (to->ipv6)
		ends.there = in6addr_loopback;
	else
		ends.there.s6_addr32[0] = htonl(INADDR_LOOPBACK);
	guard(rcu)();
	found = with_port(&ends);
	return !found || found == sk;
}

/* Whether the address is outside, and it as the host has it. */
static bool is_outside(struct sock *sk, struct sockaddr *uaddr, int length,
		       struct hosted_address *to)
{
	return hosted_leaves(sk, uaddr, length, to) || was_heard(sk, to);
}

void hosted_datagram_answers(struct sk_buff *skb, const struct hosted_ends *ends)
{
	struct hosted_address to;
	struct beside *it;
	struct sock *sk;
	int error;

	guard(rcu)();
	sk = with_port(ends);
	if (!sk || !link_of(sk))
		goto drop;
	it = beside(sk);
	to = other_side(sk, ends);
	HOSTED_SENT_OF(skb) = 0;
	spin_lock_bh(&it->held.lock);
	error = skb_queue_empty(&it->held) ? hosted_forward_send(link_of(sk), skb, &to) : -EAGAIN;
	/* What has no room to wait is lost, as on any device. */
	if (error == -EAGAIN && it->held_bytes + skb->len <= HOSTED_HELD_MOST) {
		skb_dst_drop(skb);
		nf_reset_ct(skb);
		__skb_queue_tail(&it->held, skb);
		it->held_bytes += skb->len;
		skb = NULL;
	}
	spin_unlock_bh(&it->held.lock);
	if (!error) {
		consume_skb(skb);
		return;
	}
	if (error != -EAGAIN)
		hosted_forward_refuse(ends, -error, skb_transport_header(skb));
drop:
	kfree_skb(skb);
}

/* Whose an answer that waits is. */
static void ends_of(const struct sk_buff *skb, struct hosted_ends *ends)
{
	*ends = (struct hosted_ends){
		.here_port = udp_hdr(skb)->source,
		.there_port = udp_hdr(skb)->dest,
		.protocol = IPPROTO_UDP,
		.ipv6 = skb->protocol == htons(ETH_P_IPV6),
	};
	if (ends->ipv6) {
		ends->here = ipv6_hdr(skb)->saddr;
		ends->there = ipv6_hdr(skb)->daddr;
	} else {
		ends->here.s6_addr32[0] = ip_hdr(skb)->saddr;
		ends->there.s6_addr32[0] = ip_hdr(skb)->daddr;
	}
}

/* Sends the answers that waited. The host tells of the socket when it takes more. */
static void send_held(struct sock *sk)
{
	struct beside *it = beside(sk);
	struct hosted_address to;
	struct hosted_ends ends;
	struct sk_buff *skb;
	int error;

	/* The lock is taken in any case: one that is just told to wait is there afterwards. */
	spin_lock_bh(&it->held.lock);
	while ((skb = skb_peek(&it->held))) {
		ends_of(skb, &ends);
		to = other_side(sk, &ends);
		error = hosted_forward_send(link_of(sk), skb, &to);
		if (error == -EAGAIN)
			break;
		__skb_unlink(skb, &it->held);
		it->held_bytes -= skb->len;
		if (error)
			hosted_forward_refuse(&ends, -error, skb_transport_header(skb));
		kfree_skb(skb);
	}
	spin_unlock_bh(&it->held.lock);
}

/* Takes what came for the socket. Whether there may be more. */
static bool take_datagrams(struct sock *sk)
{
	struct hosted_address from;
	unsigned long link;
	long length;
	int i;

	send_held(sk);
	for (i = 0; i < AT_A_TIME; i++) {
		link = link_of(sk);
		if (!link)
			return false;
		length = hosted_host->datagram_receive(link, room, LONGEST, &from);
		if (length == -EAGAIN || length == -EBADF)
			return false;
		if (length < 0) {
			/* It is about what was sent, which only one other side can be told of. */
			if (READ_ONCE(beside(sk)->connected)) {
				WRITE_ONCE(sk->sk_err, -length);
				sk_error_report(sk);
			}
			continue;
		}
		comes(sk, &from, length);
	}
	return true;
}

static void list_again(struct sock *sk);

static void take_all(struct work_struct *work)
{
	struct llist_node *list = llist_reverse_order(llist_del_all(&came));
	struct beside *it, *next;

	llist_for_each_entry_safe(it, next, list, node) {
		struct sock *sk = it->sk;

		/* Not listed any more before it looks: news from here on lists it again. */
		clear_bit(0, &it->listed);
		smp_mb__after_atomic();
		if (take_datagrams(sk))
			list_again(sk);
		sock_put(sk);
	}
}

static DECLARE_WORK(take_work, take_all);

/* The socket is somebody's, who keeps it until this returns. */
static void list_again(struct sock *sk)
{
	struct beside *it = beside(sk);

	if (test_and_set_bit(0, &it->listed))
		return;
	sock_hold(sk);
	it->sk = sk;
	llist_add(&it->node, &came);
	queue_work(system_bh_wq, &take_work);
}

void hosted_datagrams_came(struct sock *sk)
{
	list_again(sk);
}

/*
 * A port within the guest for a socket that has none: the one it has outside, where nobody has
 * that. Socket locked.
 */
static int take_port(struct sock *sk, unsigned long link)
{
	struct inet_sock *inet = inet_sk(sk);
	struct hosted_address here;
	int error;

	if (inet->inet_num)
		return 0;
	error = hosted_host->socket_here(link, &here);
	if (error)
		return error;
	if (sk->sk_prot->get_port(sk, here.port) && sk->sk_prot->get_port(sk, 0))
		return -EAGAIN;
	inet->inet_sport = htons(inet->inet_num);
	return 0;
}

/*
 * Whether others are to know the port, by which the host's programs may reach the socket at localhost: its
 * program chose it. One that the kernel chose is for what is answered to that program.
 */
static bool serves(struct sock *sk)
{
	return hosted_host->localhost && (READ_ONCE(sk->sk_userlocks) & SOCK_BINDPORT_LOCK);
}

/*
 * Has a socket of the host's beside this one, and this one a port. Socket locked, but not all the
 * time (hosted_socket_get): another thread may have done this first. Others are told
 * the port a socket is bound to, so the host is to have that very one. Only one that is bound
 * within the guest may have another outside, which nobody is told.
 */
static int reach_out(struct sock *sk)
{
	struct hosted_address at;
	unsigned long wanted;
	void *pages;
	long link;
	int error;

	if (link_of(sk))
		return take_port(sk, link_of(sk));
	if (!READ_ONCE(room)) {
		pages = (void *)__get_free_pages(GFP_KERNEL, get_order(LONGEST));
		if (!pages)
			return -ENOMEM;
		if (cmpxchg(&room, NULL, pages))
			free_pages((unsigned long)pages, get_order(LONGEST));
	}
again:
	wanted = 0;
	if (hosted_is_for_others(sk, &at) || (serves(sk) && hosted_is_at_localhost(sk, &at))) {
		wanted = HOSTED_DATAGRAM_EXACT;
		if (serves(sk))
			wanted |= HOSTED_DATAGRAM_SERVES;
		/* At the address of a group, it hears what comes to the group at any of the host's. */
		if (at.ipv6 ? ipv6_addr_is_multicast(&sk->sk_v6_rcv_saddr) :
			      ipv4_is_multicast(inet_sk(sk)->inet_rcv_saddr))
			memset(at.bytes, 0, sizeof(at.bytes));
	} else {
		memset(at.bytes, 0, sizeof(at.bytes));
		at.ipv6 = sk->sk_family == PF_INET6;
	}
	if (sk->sk_reuse || sk->sk_reuseport)
		wanted |= HOSTED_DATAGRAM_SHARED;
	if (ipv6_only_sock(sk))
		wanted |= HOSTED_DATAGRAM_V6ONLY;
	link = hosted_host->datagram_open(current->thread.guest, &at, wanted);
	if (hosted_socket_wanted(link)) {
		error = hosted_socket_get(sk, link);
		if (error)
			return error;
		if (link_of(sk))
			return take_port(sk, link_of(sk));
		goto again;
	}
	if (link < 0)
		return link;
	error = take_port(sk, link) ?: hosted_link_join(sk, link);
	if (error) {
		hosted_host->link_close(link);
		return error;
	}
	WRITE_ONCE(beside(sk)->link, link);
	hosted_groups_join(sk, &beside(sk)->groups, link);
	if (wanted & HOSTED_DATAGRAM_SERVES) {
		hosted_say_program(sk, link);
		hosted_host->socket_listen(current->thread.guest, link, 0);
	}
	/* The host tells of what comes once it was asked in vain. */
	list_again(sk);
	return 0;
}

/* Whether a program says that its datagrams are to arrive whole or not at all. */
static void pass_whole(struct sock *sk)
{
	int pmtu = sk->sk_family == PF_INET6 ? READ_ONCE(inet6_sk(sk)->pmtudisc) :
					       READ_ONCE(inet_sk(sk)->pmtudisc);
	bool whole = pmtu >= IP_PMTUDISC_DO && pmtu <= IP_PMTUDISC_PROBE;

	BUILD_BUG_ON(IP_PMTUDISC_DO != IPV6_PMTUDISC_DO || IP_PMTUDISC_PROBE != IPV6_PMTUDISC_PROBE);
	if (whole == beside(sk)->whole)
		return;
	beside(sk)->whole = whole;
	hosted_host->link_set(link_of(sk), HOSTED_SOCKET_WHOLE, whole);
}

static int send_one(struct sock *sk, const struct hosted_address *to, const void *bytes,
		    size_t length, long *timeo)
{
	unsigned long link = link_of(sk), thread = current->thread.guest;
	int error = hosted_packet_sends(sk, to, length);

	if (error)
		return error;
	for (;;) {
		error = hosted_host->datagram_send(thread, link, to, bytes, length);
		if (hosted_socket_wanted(error))
			error = hosted_socket_try(sk, error, &thread);
		else if (error == -EAGAIN)
			error = hosted_link_wait(sk, link, timeo,
						 HOSTED_LINK_SPACE | HOSTED_LINK_BROKEN, 0);
		else
			return error;
		if (error)
			return error;
	}
}

/* Sends what msg has to `to`, or to the peer with NULL, in pieces of `piece` bytes if not 0. */
static int send_out(struct sock *sk, struct msghdr *msg, size_t size,
		    const struct hosted_address *to, size_t piece)
{
	size_t done, length;
	long timeo;
	void *bytes;
	int error;

	if (size > LONGEST)
		return -EMSGSIZE;
	if (piece && DIV_ROUND_UP(size, piece) > UDP_MAX_SEGMENTS)
		return -EINVAL;
	bytes = kvmalloc(max_t(size_t, size, 1), GFP_KERNEL);
	if (!bytes)
		return -ENOBUFS;
	error = -EFAULT;
	if (!copy_from_iter_full(bytes, size, &msg->msg_iter))
		goto free;
	lock_sock(sk);
	error = sock_error(sk) ?: reach_out(sk);
	if (error)
		goto release;
	pass_whole(sk);
	hosted_groups_pass(sk, &beside(sk)->groups, link_of(sk));
	timeo = sock_sndtimeo(sk, msg->msg_flags & MSG_DONTWAIT);
	done = 0;
	do {
		length = piece ? min(piece, size - done) : size;
		error = send_one(sk, to, bytes + done, length, &timeo);
		done += length;
	} while (!error && done < size);
release:
	release_sock(sk);
free:
	kvfree(bytes);
	return error ?: size;
}

/*
 * Asks the programs of the control group whether this may be sent, which may also send it
 * elsewhere, but not back into the guest. An IPv4 address in an IPv6 one is for those of IPv4,
 * as it is to the kernel.
 */
static int ask_policy(struct sock *sk, struct msghdr *msg, struct hosted_address *to)
{
	struct sockaddr_in6 *v6 = msg->msg_name;
	struct sockaddr_in v4 = { .sin_family = AF_INET, .sin_port = htons(to->port) };
	struct in6_addr from = {};	/* what they may say of this side's address, for the host */
	int length = sizeof(v4), error;

	if (to->ipv6) {
		error = BPF_CGROUP_RUN_PROG_UDP6_SENDMSG_LOCK(sk, (struct sockaddr *)v6,
							      &msg->msg_namelen, &from);
	} else {
		memcpy(&v4.sin_addr, to->bytes, sizeof(v4.sin_addr));
		error = BPF_CGROUP_RUN_PROG_UDP4_SENDMSG_LOCK(sk, (struct sockaddr *)&v4, &length,
							      &from);
		if (sk->sk_family == PF_INET6) {
			ipv6_addr_set_v4mapped(v4.sin_addr.s_addr, &v6->sin6_addr);
			v6->sin6_port = v4.sin_port;
		} else {
			memcpy(msg->msg_name, &v4, sizeof(v4));
		}
	}
	if (error)
		return error;
	if (!is_outside(sk, msg->msg_name, msg->msg_namelen, to) &&
	    !hosted_asks_names(sk, msg->msg_name, msg->msg_namelen, false, to))
		return -EADDRNOTAVAIL;
	if (!to->port)
		return -EADDRNOTAVAIL;
	return 0;
}

static int datagram_sendmsg(struct socket *sock, struct msghdr *msg, size_t size)
{
	struct sock *sk = sock->sk;
	struct sockaddr *name = msg->msg_name;
	struct hosted_address to;
	u16 piece = READ_ONCE(udp_sk(sk)->gso_size);
	bool outside, names;
	int error;

	outside = name ? is_outside(sk, name, msg->msg_namelen, &to) :
			 READ_ONCE(beside(sk)->connected);
	names = hosted_asks_names(sk, name, msg->msg_namelen, outside, &to);
	if ((!outside && !names) || !current->thread.guest)
		return own(sock)->sendmsg(sock, msg, size);
	if ((msg->msg_flags & (MSG_OOB | MSG_MORE)) || udp_test_bit(CORK, sk))
		return -EOPNOTSUPP;
	if (name && !to.port)
		return -EINVAL;
	if (msg->msg_controllen) {
		/* From which address and with which marks: the host decides. */
		error = udp_cmsg_send(sk, msg, &piece);
		if (error < 0)
			return error;
	}
	if (name && !READ_ONCE(beside(sk)->connected)) {
		error = ask_policy(sk, msg, &to);
		if (error)
			return error;
		names = to.port == HOSTED_NAMES_PORT;
	}
	if (names)
		return hosted_names_ask(sk, msg, size, &to);
	return send_out(sk, msg, size, name ? &to : NULL, piece);
}

/*
 * The socket is for one other side that is outside, or not any more. Socket locked, but not all the
 * time (hosted_socket_get).
 */
static int set_peer(struct sock *sk, const struct hosted_address *to)
{
	unsigned long thread = current->thread.guest;
	int error = 0;

	while (link_of(sk) && (to || beside(sk)->connected)) {
		error = hosted_host->datagram_peer(thread, link_of(sk), to);
		if (!hosted_socket_wanted(error))
			break;
		error = hosted_socket_try(sk, error, &thread);
		if (error)
			break;
	}
	if (error && to)
		return error;
	/* This side's address was the host's for that one other side. */
	if (!to && beside(sk)->connected) {
		inet_sk(sk)->inet_saddr = inet_sk(sk)->inet_rcv_saddr;
		if (sk->sk_family == PF_INET6)
			inet6_sk(sk)->saddr = sk->sk_v6_rcv_saddr;
	}
	WRITE_ONCE(beside(sk)->connected, !!to);
	return 0;
}

static int connect_outside(struct sock *sk, struct hosted_address *to)
{
	int error;

	error = reach_out(sk) ?: set_peer(sk, to);
	if (error)
		return error;
	hosted_note_peer(sk, to);
	hosted_note_here(sk, link_of(sk));
	/* The kernel's own port stays the one it has. */
	inet_sk(sk)->inet_sport = htons(inet_sk(sk)->inet_num);
	sk->sk_state = TCP_ESTABLISHED;
	return 0;
}

static int datagram_connect(struct socket *sock, struct sockaddr *uaddr, int length, int flags)
{
	struct sock *sk = sock->sk;
	struct hosted_address to;
	int error;

	if (!current->thread.guest || !is_outside(sk, uaddr, length, &to)) {
		lock_sock(sk);
		set_peer(sk, NULL);
		release_sock(sk);
		return own(sock)->connect(sock, uaddr, length, flags);
	}
	/*
	 * The programs of a control group see the address first. For datagrams the kernel's own
	 * function locks the socket itself, so it is called before the socket is locked here.
	 */
	if (BPF_CGROUP_PRE_CONNECT_ENABLED(sk)) {
		error = sk->sk_prot->pre_connect(sk, uaddr, length);
		if (error)
			return error;
		/* Such a program may send it elsewhere, but not back into the guest. */
		if (!is_outside(sk, uaddr, length, &to))
			return -EADDRNOTAVAIL;
	}
	lock_sock(sk);
	error = connect_outside(sk, &to);
	release_sock(sk);
	return error;
}

/* As for TCP: the kernel has its say first, and tries another port when it chose one. */
static int datagram_bind(struct socket *sock, struct sockaddr *uaddr, int length)
{
	struct sock *sk = sock->sk;
	struct hosted_address at;
	int error, tries = HOSTED_PORTS_TRIED;

	do {
		error = hosted_network_bind(sock, own(sock), uaddr, length);
		if (error)
			return error;
		lock_sock(sk);
		if (!link_of(sk) && hosted_is_for_others(sk, &at)) {
			error = reach_out(sk);
			if (error && !link_of(sk)) {
				sk->sk_prot->unhash(sk);
				hosted_unbind(sk);
			}
		} else if (!link_of(sk) && serves(sk) && hosted_is_at_localhost(sk, &at)) {
			/* That no program of the host's reaches it is no news to this one. */
			reach_out(sk);
		}
		release_sock(sk);
	} while (error == -EADDRINUSE &&
		 !((struct sockaddr_in *)uaddr)->sin_port && --tries);
	return error;
}

/*
 * Another program ends the socket's connection, as a system does when a VPN begins (sock_diag).
 * The kernel's UDP forgets the other side, and so does the host's socket beside it: what the
 * program sends next has no way out that the connection had. A program that connected the socket
 * again in between keeps what it has now.
 */
static int datagram_abort(struct sock *sk, int error)
{
	bool locked = !has_current_bpf_ctx();

	udp_abort(sk, error);
	if (locked)
		lock_sock(sk);
	if (!sock_flag(sk, SOCK_DEAD) && sk->sk_state != TCP_ESTABLISHED)
		set_peer(sk, NULL);
	if (locked)
		release_sock(sk);
	return 0;
}

static int datagram_ioctl(struct socket *sock, unsigned int cmd, unsigned long arg)
{
	int error = hosted_network_ioctl(sock, cmd, arg);

	return error != -ENOIOCTLCMD ? error : own(sock)->ioctl(sock, cmd, arg);
}

static int datagram_release(struct socket *sock)
{
	struct sock *sk = sock->sk;
	unsigned long link;

	if (sk) {
		lock_sock(sk);
		hosted_groups_forget(sk, &beside(sk)->groups);
		link = link_of(sk);
		if (link) {
			hosted_link_leave(link);
			WRITE_ONCE(beside(sk)->link, 0);
			hosted_host->link_close(link);
		}
		release_sock(sk);
	}
	return own(sock)->release(sock);
}

static __poll_t datagram_poll_both(struct file *file, struct socket *sock, poll_table *wait)
{
	__poll_t mask = own(sock)->poll(file, sock, wait);
	unsigned long link = link_of(sock->sk);

	if (link && !(hosted_host->link_state(link) & HOSTED_LINK_SPACE))
		mask &= ~(EPOLLOUT | EPOLLWRNORM | EPOLLWRBAND);
	return mask;
}

/* A socket for both kinds of addresses may become one for IPv4, and has these functions still. */
static int datagram_setsockopt(struct socket *sock, int level, int name, sockptr_t value,
			       unsigned int length)
{
	int error;

	/* The host's socket beside it does not change. */
	if (level == SOL_IPV6 && name == IPV6_ADDRFORM && link_of(sock->sk))
		return -EBUSY;
	lock_sock(sock->sk);
	error = hosted_groups_set(sock->sk, &beside(sock->sk)->groups, link_of(sock->sk), level,
				  name, value, length);
	release_sock(sock->sk);
	if (error != -ENOIOCTLCMD)
		return error;
	error = own(sock)->setsockopt(sock, level, name, value, length);
	if (sock->ops == &inet_dgram_ops)
		WRITE_ONCE(sock->ops, &datagram_ops[0]);
	return error;
}

/* Nobody has the socket any more. */
static void let_go(struct sock *sk, int which)
{
	xa_destroy(&beside(sk)->itself);
	__skb_queue_purge(&beside(sk)->held);
	kernel_destruct[which](sk);
}

static void destruct_v4(struct sock *sk)
{
	let_go(sk, 0);
}

static void destruct_v6(struct sock *sk)
{
	let_go(sk, 1);
}

static int init(struct sock *sk, int which, void (*destruct)(struct sock *sk))
{
	int error;

	if (sk->sk_socket)
		sk->sk_socket->ops = &datagram_ops[which];
	xa_init_flags(&beside(sk)->itself, XA_FLAGS_LOCK_BH);
	skb_queue_head_init(&beside(sk)->held);
	error = kernel_init[which](sk);
	/* It is the same function for every socket of the kind. */
	WRITE_ONCE(kernel_destruct[which], sk->sk_destruct);
	sk->sk_destruct = destruct;
	return error;
}

static int init_v4(struct sock *sk)
{
	return init(sk, 0, destruct_v4);
}

static int init_v6(struct sock *sk)
{
	return init(sk, 1, destruct_v6);
}

static void __init take(int which, struct proto *proto, const struct proto_ops *ops,
			int (*init)(struct sock *sk))
{
	struct proto_ops *made = &datagram_ops[which];

	*made = *ops;
	made->release = datagram_release;
	made->bind = datagram_bind;
	made->connect = datagram_connect;
	made->poll = datagram_poll_both;
	made->ioctl = datagram_ioctl;
	made->setsockopt = datagram_setsockopt;
	made->sendmsg = datagram_sendmsg;
	kernel_init[which] = proto->init;
	proto->init = init;
	proto->obj_size = BESIDE_AT + sizeof(struct beside);
	proto->diag_destroy = datagram_abort;
}

/* Before the kernel makes room for sockets by what is said here. */
static int __init datagram_start(void)
{
	take(0, &udp_prot, &inet_dgram_ops, init_v4);
	take(1, &udpv6_prot, &inet6_dgram_ops, init_v6);
	return 0;
}
core_initcall(datagram_start);

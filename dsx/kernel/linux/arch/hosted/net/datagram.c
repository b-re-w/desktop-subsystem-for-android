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
 * The host interrupts when something came. It is taken after the interrupt, until there is no
 * more or other sockets had to wait long enough.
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
#include <net/inet_common.h>
#include <net/ipv6.h>
#include <net/sock.h>
#include <net/transp_v6.h>
#include <net/udp.h>

#include <asm/host.h>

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
	unsigned long listed;	/* bit 0: it is in `came` */
	struct llist_node node;
	struct sock *sk;
};

#define BESIDE_AT	ALIGN(MAX(sizeof(struct udp_sock), sizeof(struct udp6_sock)), \
			      __alignof__(struct beside))

static struct proto_ops datagram_ops[2];	/* for IPv4 and for IPv6 */
static int (*kernel_init[2])(struct sock *sk);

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

/* The datagram as the kernel has it from a device, less what a device would check. */
static struct sk_buff *as_packet(struct sock *sk, const struct hosted_address *from,
				 const void *bytes, int length)
{
	struct sk_buff *skb = hosted_packet(sk, from, false, length, length);

	if (!skb)
		return NULL;
	skb_put_data(skb, bytes, length);
	if (hosted_packet_enters(sk, skb))
		return NULL;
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

void hosted_datagram_put(struct sock *sk, const struct hosted_address *from, const void *bytes,
			 int length)
{
	struct sk_buff *skb = as_packet(sk, from, bytes, length);
	enum skb_drop_reason reason;

	if (!skb || sk_filter_trim_cap(sk, skb, sizeof(struct udphdr), &reason)) {
		udp_drops_inc(sk);
		kfree_skb(skb);
		return;
	}
	udp_csum_pull_header(skb);
	if (__udp_enqueue_schedule_skb(sk, skb))
		kfree_skb(skb);
}

/* Takes what came for the socket. Whether there may be more. */
static bool take_datagrams(struct sock *sk)
{
	struct hosted_address from;
	unsigned long link;
	long length;
	int i;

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
		hosted_datagram_put(sk, &from, room, length);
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
	if (hosted_is_for_others(sk, &at)) {
		wanted = HOSTED_DATAGRAM_EXACT;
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
	if (!hosted_leaves(sk, msg->msg_name, msg->msg_namelen, to) &&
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

	outside = name ? hosted_leaves(sk, name, msg->msg_namelen, &to) :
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

	if (!current->thread.guest || !hosted_leaves(sk, uaddr, length, &to)) {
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
		if (!hosted_leaves(sk, uaddr, length, &to))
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

static int init_v4(struct sock *sk)
{
	if (sk->sk_socket)
		sk->sk_socket->ops = &datagram_ops[0];
	return kernel_init[0](sk);
}

static int init_v6(struct sock *sk)
{
	if (sk->sk_socket)
		sk->sk_socket->ops = &datagram_ops[1];
	return kernel_init[1](sk);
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

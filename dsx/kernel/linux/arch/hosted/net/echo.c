// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Echo requests of ICMP that leave the guest, as ping sends them.
 *
 * A program's ping socket (SOCK_DGRAM, with IPPROTO_ICMP or IPPROTO_ICMPV6) is this kernel's, and
 * reaches the guest's own addresses as ever. The host gives a program without privileges no
 * socket for ICMP, but it sends echo requests for any program and says what came back for each.
 * So a request to another computer goes to the host with what the program put in it, sent by the
 * program's own host process, after this kernel's rules for packets had their say. What came back
 * comes into the kernel's own socket as if a device had brought it: a reply into the queue that
 * the program reads, and an error as the kernel's ICMP hands one to the socket, so that the
 * socket's error and IP_RECVERR work as ever.
 *
 * The host interrupts when something came. It is taken after the interrupt, until there is no
 * more or other sockets had to wait long enough.
 */

#include <linux/icmp.h>
#include <linux/icmpv6.h>
#include <linux/init.h>
#include <linux/ip.h>
#include <linux/ipv6.h>
#include <linux/llist.h>
#include <linux/mm.h>
#include <linux/net.h>
#include <linux/skbuff.h>
#include <linux/slab.h>
#include <linux/workqueue.h>
#include <net/checksum.h>
#include <net/icmp.h>
#include <net/ip.h>
#include <net/ip6_checksum.h>
#include <net/ipv6.h>
#include <net/ping.h>
#include <net/sock.h>
#include <net/transp_v6.h>

#include <asm/host.h>

#include "link.h"
#include "network.h"
#include "packet.h"

/* The longest answer there is, and how many one socket has taken at a time. */
#define LONGEST		65535
#define AT_A_TIME	64

/* What a ping socket has here after what the kernel has of it. */
struct beside {
	unsigned long link;		/* the host's number for its requests, 0 for none */
	struct hosted_address peer;	/* where it is connected to outside */
	bool connected;
	unsigned long listed;		/* bit 0: it is in `came` */
	struct llist_node node;
	struct sock *sk;
};

#if IS_ENABLED(CONFIG_IPV6)
#define KERNELS_OWN	MAX(sizeof(struct inet_sock), sizeof(struct raw6_sock))
#else
#define KERNELS_OWN	sizeof(struct inet_sock)
#endif
#define BESIDE_AT	ALIGN(KERNELS_OWN, __alignof__(struct beside))

/* What the kernel does with such a socket, for IPv4 and for IPv6. */
static int (*kernels_sendmsg[2])(struct sock *sk, struct msghdr *msg, size_t len);
static int (*kernels_connect[2])(struct sock *sk, struct sockaddr *uaddr, int length);
static int (*kernels_disconnect[2])(struct sock *sk, int flags);
static void (*kernels_close[2])(struct sock *sk, long timeout);

/* The sockets something came for, and room for one answer, which one work at a time uses. */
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

static int which(struct sock *sk)
{
	return sk->sk_family == PF_INET6;
}

/*
 * The options of IPv4 a request goes with, as its header has them. A route that the socket has
 * keeps its first stop apart, as where the packet goes first: here it goes back into the route,
 * as the program gave it.
 */
static void take_options(struct hosted_echo *echo, const struct ip_options *opt)
{
	unsigned char *route;

	if (!opt->optlen || opt->optlen > sizeof(echo->options))
		return;
	memcpy(echo->options, opt->__data, opt->optlen);
	if (opt->srr) {
		route = echo->options + opt->srr - sizeof(struct iphdr);
		memmove(route + 7, route + 3, route[1] - 7);
		memcpy(route + 3, &opt->faddr, sizeof(opt->faddr));
	}
	echo->options_length = opt->optlen;
}

/* The hops a request may take and the rest the program said of it, as the socket has them. */
static int options(struct sock *sk, struct msghdr *msg, const struct hosted_address *to,
		   struct hosted_echo *echo)
{
	struct inet_sock *inet = inet_sk(sk);
	struct ip_options_rcu *own;
	struct ipcm_cookie ipc;
	int hops, error;
#if IS_ENABLED(CONFIG_IPV6)
	struct ipv6_pinfo *np;
	struct ipcm6_cookie ipc6;
	struct ipv6_txoptions opt = { .tot_len = sizeof(opt) };
	struct flowi6 flow = {};
#endif

	if (!to->ipv6) {
		ipcm_init_sk(&ipc, inet);
		if (msg->msg_controllen) {
			error = ip_cmsg_send(sk, msg, &ipc, false);
			if (error) {
				kfree(ipc.opt);
				return error;
			}
		}
		if (ipc.opt) {
			take_options(echo, &ipc.opt->opt);
			kfree(ipc.opt);
		} else {
			rcu_read_lock();
			own = rcu_dereference(inet->inet_opt);
			if (own)
				take_options(echo, &own->opt);
			rcu_read_unlock();
		}
		hops = ipv4_is_multicast(*(__be32 *)to->bytes) ? READ_ONCE(inet->mc_ttl) :
								  READ_ONCE(inet->uc_ttl);
		if (hops < 0)
			hops = READ_ONCE(sock_net(sk)->ipv4.sysctl_ip_default_ttl);
		echo->ttl = ipc.ttl ?: hops;
		echo->tos = ipc.tos;
		echo->dont_fragment = READ_ONCE(inet->pmtudisc) >= IP_PMTUDISC_DO;
		return 0;
	}
#if IS_ENABLED(CONFIG_IPV6)
	np = inet6_sk(sk);
	ipcm6_init_sk(&ipc6, sk);
	if (msg->msg_controllen) {
		ipc6.opt = &opt;
		error = ip6_datagram_send_ctl(sock_net(sk), sk, msg, &flow, &ipc6);
		if (error < 0)
			return error;
	}
	hops = ipc6.hlimit;
	if (hops < 0)
		hops = ipv6_addr_is_multicast((struct in6_addr *)to->bytes) ?
			       READ_ONCE(np->mcast_hops) : READ_ONCE(np->hop_limit);
	if (hops < 0)
		hops = READ_ONCE(sock_net(sk)->ipv6.devconf_all->hop_limit);
	echo->ttl = hops;
	echo->tos = ipc6.tclass;
	echo->dont_fragment = ipc6.dontfrag > 0 ||
			      READ_ONCE(np->pmtudisc) >= IPV6_PMTUDISC_DO;
#endif
	return 0;
}

static void list_again(struct sock *sk);

/* Has the host send requests for the socket. Socket locked, but not all the time (hosted_socket_get). */
static int reach_out(struct sock *sk)
{
	void *pages;
	long link;
	int error;

	if (link_of(sk))
		return 0;
	if (!READ_ONCE(room)) {
		pages = (void *)__get_free_pages(GFP_KERNEL, get_order(LONGEST));
		if (!pages)
			return -ENOMEM;
		if (cmpxchg(&room, NULL, pages))
			free_pages((unsigned long)pages, get_order(LONGEST));
	}
	while (hosted_socket_wanted(link = hosted_host->echo_open(current->thread.guest,
								  which(sk)))) {
		error = hosted_socket_get(sk, link);
		if (error)
			return error;
		if (link_of(sk))
			return 0;
	}
	if (link < 0)
		return link;
	error = hosted_link_join(sk, link);
	if (error) {
		hosted_host->link_close(link);
		return error;
	}
	WRITE_ONCE(beside(sk)->link, link);
	/* The host tells of what comes once it was asked in vain. */
	list_again(sk);
	return 0;
}

static int send_out(struct sock *sk, struct msghdr *msg, size_t len,
		    const struct hosted_address *to)
{
	struct hosted_echo echo = { .peer = *to, .room = READ_ONCE(sk->sk_sndbuf) };
	struct icmphdr header;
	size_t length;
	void *bytes;
	int error;

	/* An ICMPv6 echo request has the same eight bytes, in the same places. */
	BUILD_BUG_ON(sizeof(struct icmp6hdr) != sizeof(header));
	error = ping_common_sendmsg(to->ipv6 ? AF_INET6 : AF_INET, msg, len, &header,
				    sizeof(header));
	if (error)
		return error;
	error = options(sk, msg, to, &echo);
	if (error)
		return error;
	echo.peer.port = 0;
	echo.sequence = ntohs(header.un.echo.sequence);
	length = len - sizeof(header);
	bytes = kvmalloc(length ?: 1, GFP_KERNEL);
	if (!bytes)
		return -ENOBUFS;
	error = memcpy_from_msg(bytes, msg, length) ? -EFAULT : 0;
	lock_sock(sk);
	error = error ?: reach_out(sk) ?: hosted_packet_sends(sk, &echo.peer, length);
	while (!error) {
		error = hosted_host->echo_send(link_of(sk), current->thread.guest, &echo, bytes,
						length);
		if (!hosted_socket_wanted(error))
			break;
		error = hosted_socket_get(sk, error) ?: reach_out(sk);
	}
	release_sock(sk);
	kvfree(bytes);
	return error ?: len;
}

static int echo_sendmsg(struct sock *sk, struct msghdr *msg, size_t len)
{
	struct hosted_address to;
	bool outside;

	if (msg->msg_name) {
		outside = hosted_leaves(sk, msg->msg_name, msg->msg_namelen, &to);
	} else {
		lock_sock(sk);
		outside = beside(sk)->connected;
		to = beside(sk)->peer;
		release_sock(sk);
	}
	if (!outside || !current->thread.guest)
		return kernels_sendmsg[which(sk)](sk, msg, len);
	return send_out(sk, msg, len, &to);
}

/* A socket that is connected outside has its peer here, and the kernel's addresses say it. */
static int echo_connect(struct sock *sk, struct sockaddr *uaddr, int length)
{
	struct hosted_address to;

	if (!current->thread.guest || !hosted_leaves(sk, uaddr, length, &to)) {
		lock_sock(sk);
		beside(sk)->connected = false;
		release_sock(sk);
		return kernels_connect[which(sk)](sk, uaddr, length);
	}
	to.port = 0;
	lock_sock(sk);
	beside(sk)->peer = to;
	beside(sk)->connected = true;
	hosted_note_peer(sk, &to);
	sk->sk_state = TCP_ESTABLISHED;
	release_sock(sk);
	return 0;
}

static int echo_disconnect(struct sock *sk, int flags)
{
	WRITE_ONCE(beside(sk)->connected, false);
	return kernels_disconnect[which(sk)](sk, flags);
}

static void echo_close(struct sock *sk, long timeout)
{
	unsigned long link;

	lock_sock(sk);
	link = link_of(sk);
	if (link) {
		hosted_link_leave(link);
		WRITE_ONCE(beside(sk)->link, 0);
		hosted_host->link_close(link);
	}
	beside(sk)->connected = false;
	release_sock(sk);
	kernels_close[which(sk)](sk, timeout);
}

/* The packet came on the host's network of the address that sent it. Gone when not 0. */
static int enters(struct sock *sk, struct sk_buff *skb, const struct hosted_address *from)
{
	if (hosted_packet_enters(sk, skb))
		return -EPERM;
	if (!skb->dev)
		skb->dev = init_net.loopback_dev;
	skb->skb_iif = skb->dev->ifindex;
#if IS_ENABLED(CONFIG_IPV6)
	if (from->ipv6)
		IP6CB(skb)->iif = hosted_network_number(from->scope) ?: skb->dev->ifindex;
#endif
	skb->tstamp = ktime_get_real();
	return 0;
}

/* The hops the answer had left, as its IP header says them. */
static void set_hops(struct sk_buff *skb, bool ipv6, u8 hops)
{
	if (ipv6)
		ipv6_hdr(skb)->hop_limit = hops;
	else
		ip_hdr(skb)->ttl = hops;
}

/* The sum of ICMP over what is after the IP header, as the computer that answered made it. */
static void sum(struct sk_buff *skb, bool ipv6, size_t length)
{
	struct icmphdr *icmp = icmp_hdr(skb);
	__wsum partial;

	icmp->checksum = 0;
	partial = csum_partial(icmp, length, 0);
#if IS_ENABLED(CONFIG_IPV6)
	if (ipv6) {
		icmp->checksum = csum_ipv6_magic(&ipv6_hdr(skb)->saddr, &ipv6_hdr(skb)->daddr,
						 length, IPPROTO_ICMPV6, partial);
		return;
	}
#endif
	icmp->checksum = csum_fold(partial);
}

/*
 * Puts the options of IPv4 that the answer came with into its IP header, before what follows
 * the header, and has the kernel know them as it knows those of a packet that came, for
 * IP_RECVOPTS and IP_RETOPTS. The packet has room for them.
 */
static void put_options(struct sock *sk, struct sk_buff *skb, const struct hosted_echo *echo)
{
	struct ip_options_data known = {};
	int length = ALIGN(echo->options_length, 4);
	unsigned char *after = skb_transport_header(skb);
	struct iphdr *ip = ip_hdr(skb);

	if (echo->peer.ipv6 || !length || length > sizeof(echo->options))
		return;
	skb_put(skb, length);
	memmove(after + length, after, skb_tail_pointer(skb) - after - length);
	memset(ip + 1, IPOPT_END, length);
	memcpy(ip + 1, echo->options, echo->options_length);
	ip->ihl += length / 4;
	be16_add_cpu(&ip->tot_len, length);
	skb_set_transport_header(skb, skb_transport_offset(skb) + length);
	known.opt.opt.optlen = length;
	memcpy(known.opt.opt.__data, ip + 1, length);
	/* Without the packet, what is compiled is a copy: the header stays as it came. */
	if (!ip_options_compile(sock_net(sk), &known.opt.opt, NULL))
		IPCB(skb)->opt = known.opt.opt;
}

static void put_reply(struct sock *sk, const struct hosted_echo *echo, const void *bytes,
		      int length)
{
	bool ipv6 = echo->peer.ipv6;
	struct sk_buff *skb = hosted_packet(sk, &echo->peer, false, length,
					    length + sizeof(echo->options));

	if (!skb)
		return;
	skb_put_data(skb, bytes, length);
	put_options(sk, skb, echo);
	set_hops(skb, ipv6, echo->ttl);
	if (!ipv6)
		ip_send_check(ip_hdr(skb));
	icmp_hdr(skb)->un.echo.sequence = htons(echo->sequence);
	sum(skb, ipv6, sizeof(struct icmphdr) + length);
	if (enters(sk, skb, &echo->peer))
		return;
	__skb_pull(skb, skb_transport_offset(skb));
	ping_queue_rcv_skb(sk, skb);
}

/* The header of the request the error is about, from this side to where it went. */
static void put_request(struct sock *sk, struct sk_buff *skb, const struct hosted_echo *echo)
{
	struct inet_sock *inet = inet_sk(sk);
	struct icmphdr *request;
	struct iphdr *ip;
#if IS_ENABLED(CONFIG_IPV6)
	struct ipv6hdr *ip6;

	if (echo->target.ipv6) {
		ip6 = skb_put_zero(skb, sizeof(*ip6));
		ip6->version = 6;
		ip6->payload_len = htons(sizeof(*request));
		ip6->nexthdr = IPPROTO_ICMPV6;
		ip6->hop_limit = 1;
		ip6->saddr = inet6_sk(sk)->saddr;
		memcpy(&ip6->daddr, echo->target.bytes, sizeof(ip6->daddr));
	} else
#endif
	{
		ip = skb_put_zero(skb, sizeof(*ip));
		ip->version = 4;
		ip->ihl = sizeof(*ip) / 4;
		ip->tot_len = htons(sizeof(*ip) + sizeof(*request));
		ip->ttl = 1;
		ip->protocol = IPPROTO_ICMP;
		ip->saddr = inet->inet_saddr;
		memcpy(&ip->daddr, echo->target.bytes, sizeof(ip->daddr));
	}
	request = skb_put_zero(skb, sizeof(*request));
	request->type = echo->target.ipv6 ? ICMPV6_ECHO_REQUEST : ICMP_ECHO;
	request->un.echo.id = inet->inet_sport;
	request->un.echo.sequence = htons(echo->sequence);
}

/*
 * What another computer said of a request: put as the kernel's ICMP would have it when it came,
 * with the data at the request's own IP header.
 */
static void put_error(struct sock *sk, const struct hosted_echo *echo)
{
	bool ipv6 = echo->peer.ipv6;
	size_t head = ipv6 ? sizeof(struct ipv6hdr) : sizeof(struct iphdr);
	size_t inner = head + sizeof(struct icmphdr);
	struct sk_buff *skb = hosted_packet(sk, &echo->peer, false, inner, inner);
	struct icmphdr *icmp;

	if (!skb)
		return;
	icmp = icmp_hdr(skb);
	icmp->type = echo->type;
	icmp->code = echo->code;
	icmp->un.gateway = 0;
	if (ipv6)
		icmp->un.gateway = htonl(echo->info);
	else if (echo->type == ICMP_DEST_UNREACH && echo->code == ICMP_FRAG_NEEDED)
		icmp->un.frag.mtu = htons(echo->info);
	put_request(sk, skb, echo);
	set_hops(skb, ipv6, echo->ttl);
	sum(skb, ipv6, sizeof(struct icmphdr) + inner);
	if (enters(sk, skb, &echo->peer))
		return;
	__skb_pull(skb, skb_transport_offset(skb) + sizeof(struct icmphdr));
	rcu_read_lock();
	ping_err(skb, head, echo->info);
	rcu_read_unlock();
	consume_skb(skb);
}

/* Takes what came for the socket. Whether there may be more. */
static bool take_echoes(struct sock *sk)
{
	struct hosted_echo echo;
	unsigned long link;
	long length;
	int i;

	for (i = 0; i < AT_A_TIME; i++) {
		link = link_of(sk);
		if (!link)
			return false;
		length = hosted_host->echo_receive(link, &echo, room, LONGEST);
		if (length == -EAGAIN || length == -EBADF)
			return false;
		if (length < 0)
			continue;
		if (echo.type == (echo.peer.ipv6 ? ICMPV6_ECHO_REPLY : ICMP_ECHOREPLY))
			put_reply(sk, &echo, room, length);
		else
			put_error(sk, &echo);
	}
	return true;
}

static void take_all(struct work_struct *work)
{
	struct llist_node *list = llist_reverse_order(llist_del_all(&came));
	struct beside *it, *next;

	llist_for_each_entry_safe(it, next, list, node) {
		struct sock *sk = it->sk;

		/* Not listed any more before it looks: news from here on lists it again. */
		clear_bit(0, &it->listed);
		smp_mb__after_atomic();
		if (take_echoes(sk))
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

void hosted_echoes_came(struct sock *sk)
{
	list_again(sk);
}

static void __init take(int which, struct proto *proto)
{
	kernels_sendmsg[which] = proto->sendmsg;
	kernels_connect[which] = proto->connect;
	kernels_disconnect[which] = proto->disconnect;
	kernels_close[which] = proto->close;
	proto->sendmsg = echo_sendmsg;
	proto->connect = echo_connect;
	proto->disconnect = echo_disconnect;
	proto->close = echo_close;
	proto->obj_size = BESIDE_AT + sizeof(struct beside);
}

/* Before the kernel makes room for sockets by what is said here. */
static int __init echo_start(void)
{
	take(0, &ping_prot);
#if IS_ENABLED(CONFIG_IPV6)
	take(1, &pingv6_prot);
#endif
	return 0;
}
core_initcall(echo_start);

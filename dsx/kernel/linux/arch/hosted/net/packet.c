// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Packets, for who decides about them and counts them.
 *
 * What a program exchanges with other computers goes through sockets of the host's, and the guest
 * makes no packet of it. Yet a guest has rules for packets: the filters' tables and the programs
 * of a control group say which program may use which network, and count what each one sends and
 * receives. So they are shown one for every piece that passes, with the addresses, the ports, the
 * length and the socket it would have had, and what they say holds. Nobody sends that packet.
 *
 * It does not have the bytes themselves, which are somewhere else by then: who looks for them is
 * told that they cannot be read. A datagram that came is a whole packet.
 *
 * The network it is on is a device to these rules, with a name and a number. Those are devices that
 * the kernel never hears of, so no program finds one, and nothing can be sent to it.
 */

#include <linux/bpf-cgroup.h>
#include <linux/icmp.h>
#include <linux/icmpv6.h>
#include <linux/init.h>
#include <linux/ip.h>
#include <linux/ipv6.h>
#include <linux/netdevice.h>
#include <linux/netfilter.h>
#include <linux/netfilter/nf_conntrack_common.h>
#include <linux/tcp.h>
#include <linux/udp.h>
#include <net/dst.h>
#include <net/inet_sock.h>
#include <net/ip6_route.h>
#include <net/route.h>

#include "link.h"
#include "names.h"
#include "network.h"
#include "packet.h"

/* Rules look at the way a packet goes, which every one that leaves has. These lead nowhere. */
static struct rtable *way_v4 __ro_after_init;
static struct rt6_info *way_v6 __ro_after_init;

static void put_v4(struct sk_buff *skb, const void *from, const void *to, u8 protocol, size_t length)
{
	struct iphdr *ip = skb_put_zero(skb, sizeof(*ip));

	ip->version = 4;
	ip->ihl = sizeof(*ip) / 4;
	ip->tot_len = htons(min_t(size_t, sizeof(*ip) + length, U16_MAX));
	ip->ttl = 64;
	ip->protocol = protocol;
	memcpy(&ip->saddr, from, sizeof(ip->saddr));
	memcpy(&ip->daddr, to, sizeof(ip->daddr));
	skb->protocol = htons(ETH_P_IP);
}

static void put_v6(struct sk_buff *skb, const void *from, const void *to, u8 protocol, size_t length)
{
	struct ipv6hdr *ip = skb_put_zero(skb, sizeof(*ip));

	ip->version = 6;
	ip->payload_len = htons(min_t(size_t, length, U16_MAX));
	ip->nexthdr = protocol;
	ip->hop_limit = 64;
	memcpy(&ip->saddr, from, sizeof(ip->saddr));
	memcpy(&ip->daddr, to, sizeof(ip->daddr));
	skb->protocol = htons(ETH_P_IPV6);
}

/* How long the header after the IP header is. */
static int ports_length(u8 protocol)
{
	switch (protocol) {
	case IPPROTO_UDP:
		return sizeof(struct udphdr);
	case IPPROTO_ICMP:
	case IPPROTO_ICMPV6:
		return sizeof(struct icmphdr);
	default:
		return sizeof(struct tcphdr);
	}
}

/*
 * The header after the IP header. A ping socket's port is the number its echo requests have, and
 * what comes to it is an answer.
 */
static void put_ports(struct sk_buff *skb, u8 protocol, bool out, __be16 from, __be16 to,
		      size_t length)
{
	struct icmphdr *icmp;
	struct tcphdr *tcp;
	struct udphdr *udp;

	if (protocol == IPPROTO_ICMP || protocol == IPPROTO_ICMPV6) {
		icmp = skb_put_zero(skb, sizeof(*icmp));
		if (protocol == IPPROTO_ICMP)
			icmp->type = out ? ICMP_ECHO : ICMP_ECHOREPLY;
		else
			icmp->type = out ? ICMPV6_ECHO_REQUEST : ICMPV6_ECHO_REPLY;
		icmp->un.echo.id = out ? from : to;
		return;
	}
	if (protocol == IPPROTO_UDP) {
		udp = skb_put_zero(skb, sizeof(*udp));
		udp->source = from;
		udp->dest = to;
		udp->len = htons(sizeof(*udp) + length);
		return;
	}
	tcp = skb_put_zero(skb, sizeof(*tcp));
	tcp->source = from;
	tcp->dest = to;
	tcp->doff = sizeof(*tcp) / 4;
	tcp->syn = !length;
	tcp->ack = !!length;
}

struct sk_buff *hosted_packet(struct sock *sk, const struct hosted_address *peer, bool out,
			      size_t length, size_t room)
{
	int head = peer->ipv6 ? sizeof(struct ipv6hdr) : sizeof(struct iphdr);
	u8 protocol = sk->sk_protocol;
	int ports = ports_length(protocol);
	struct sk_buff *skb = alloc_skb(head + ports + room, GFP_ATOMIC | __GFP_NOWARN);
	__be16 here_port = inet_sk(sk)->inet_sport, peer_port = htons(peer->port);
	const void *here = &inet_sk(sk)->inet_saddr;

	if (!skb)
		return NULL;
	if (peer->ipv6)
		here = &inet6_sk(sk)->saddr;
	skb_reset_network_header(skb);
	(peer->ipv6 ? put_v6 : put_v4)(skb, out ? here : peer->bytes, out ? peer->bytes : here,
				       protocol, ports + length);
	skb_set_transport_header(skb, head);
	put_ports(skb, protocol, out, out ? here_port : peer_port, out ? peer_port : here_port,
		  length);
	/* The host looks at the sums, and makes them. */
	skb->ip_summed = CHECKSUM_UNNECESSARY;
	/* Rules know a program of this computer by the device, as they do on any other. */
	skb->dev = hosted_is_loopback(peer) ? sock_net(sk)->loopback_dev :
					      hosted_network_device(here, peer->ipv6);
	return skb;
}

/* Who takes a packet away to judge it later may not bring it back: what it tells of is over. */
static int not_again(struct net *net, struct sock *sk, struct sk_buff *skb)
{
	kfree_skb(skb);
	return 0;
}

/* Has the packet pass the tables at one place. It is gone when it is not 0. */
static int pass(struct sock *sk, struct sk_buff *skb, bool out, unsigned int place)
{
	int says = nf_hook(skb->protocol == htons(ETH_P_IPV6) ? NFPROTO_IPV6 : NFPROTO_IPV4, place,
			   sock_net(sk), out ? sk : NULL, skb, out ? NULL : skb->dev,
			   out ? skb->dev : NULL, not_again);

	return says == 1 ? 0 : says ?: -EPERM;
}

/* The caller keeps the socket. A rule that takes a packet from its socket looks for one of these. */
static void nothing_to_let_go(struct sk_buff *skb)
{
}

static int pass_tables(struct sock *sk, struct sk_buff *skb, bool out, bool asked)
{
	u8 kind = skb->pkt_type;
	int error;

	/* A connection that is the host's is not followed here, and none of it is translated. */
	skb_set_nfct(skb, IP_CT_UNTRACKED);
	/* Whose it is. */
	skb->sk = sk;
	skb->destructor = nothing_to_let_go;
	/* A rule that answers who sent it has nobody to answer: the error is the program's. */
	skb->pkt_type = out ? PACKET_OUTGOING : PACKET_OTHERHOST;
	error = asked ? 0 : pass(sk, skb, out, out ? NF_INET_LOCAL_OUT : NF_INET_PRE_ROUTING);
	error = error ?: pass(sk, skb, out, out ? NF_INET_POST_ROUTING : NF_INET_LOCAL_IN);
	if (error)
		return error;
	skb_orphan(skb);
	skb->pkt_type = kind;
	nf_reset_ct(skb);
	return 0;
}

int hosted_packet_enters(struct sock *sk, struct sk_buff *skb)
{
	return pass_tables(sk, skb, false, false);
}

int hosted_packet_stays(struct sock *sk, struct sk_buff *skb, const struct hosted_address *peer)
{
	const void *here = &inet_sk(sk)->inet_saddr;
	struct udphdr *udp = udp_hdr(skb);

	if (peer->ipv6) {
		here = &inet6_sk(sk)->saddr;
		memcpy(&ipv6_hdr(skb)->saddr, peer->bytes, sizeof(struct in6_addr));
		memcpy(&ipv6_hdr(skb)->daddr, here, sizeof(struct in6_addr));
	} else {
		memcpy(&ip_hdr(skb)->saddr, peer->bytes, sizeof(__be32));
		memcpy(&ip_hdr(skb)->daddr, here, sizeof(__be32));
	}
	udp->source = htons(peer->port);
	udp->dest = inet_sk(sk)->inet_sport;
	skb->ip_summed = CHECKSUM_UNNECESSARY;
	skb->dev = hosted_is_loopback(peer) ? sock_net(sk)->loopback_dev :
					      hosted_network_device(here, peer->ipv6);
	memset(skb->cb, 0, sizeof(skb->cb));
	return pass_tables(sk, skb, false, true);
}

static int ask_group(struct sock *sk, struct sk_buff *skb, bool out)
{
	int says;

	if (!out)
		return BPF_CGROUP_RUN_PROG_INET_INGRESS(sk, skb);
	skb->sk = sk;
	says = BPF_CGROUP_RUN_PROG_INET_EGRESS(sk, skb);
	skb->sk = NULL;
	if (says == NET_XMIT_CN)
		return 0;
	return says > 0 ? -ENOBUFS : says;
}

static int ask(struct sock *sk, const struct hosted_address *peer, bool out, size_t length)
{
	struct hosted_address connected;
	struct sk_buff *skb;
	int error;

	/* Not for the host's own programs, which are no computer elsewhere. */
	if (sk->sk_family != PF_INET && sk->sk_family != PF_INET6)
		return 0;
	if (!peer) {
		hosted_peer(sk, &connected);
		peer = &connected;
	}
	skb = hosted_packet(sk, peer, out, length, 0);
	if (!skb)
		return -ENOBUFS;
	/* As long as it would be, and these bytes are nowhere. */
	skb->len += length;
	skb->data_len = length;
	local_bh_disable();
	if (out) {
		skb->mark = READ_ONCE(sk->sk_mark);
		skb->priority = READ_ONCE(sk->sk_priority);
		if (peer->ipv6 ? !!way_v6 : !!way_v4)
			skb_dst_set_noref(skb, peer->ipv6 ? &way_v6->dst : &way_v4->dst);
	}
	error = pass_tables(sk, skb, out, false);
	if (!error) {
		error = ask_group(sk, skb, out);
		consume_skb(skb);
	}
	local_bh_enable();
	return error;
}

int hosted_packet_sends(struct sock *sk, const struct hosted_address *to, size_t length)
{
	return ask(sk, to, true, length);
}

int hosted_packet_comes(struct sock *sk, const struct hosted_address *from, size_t length)
{
	return ask(sk, from, false, length);
}

static int __init packet_start(void)
{
	way_v4 = rt_dst_alloc(init_net.loopback_dev, 0, RTN_UNICAST, true);
	way_v6 = ip6_dst_alloc(&init_net, init_net.loopback_dev, DST_NOXFRM);
	return way_v4 && way_v6 ? 0 : -ENOMEM;
}
late_initcall(packet_start);

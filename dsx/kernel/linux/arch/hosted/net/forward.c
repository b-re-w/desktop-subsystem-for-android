// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Packets that the guest forwards to other computers.
 *
 * A program's socket reaches other computers through one of the host's, and no packet is made
 * (socket.c). A container has a network of its own: its packets come to the guest's bridge, and the
 * guest is their router. The guest has no device that leads to another computer, and no route. So a
 * packet that is to be forwarded and that the guest has no way for goes on here: as over a device,
 * through every rule for forwarded packets and with its address translated where a rule says so, and
 * then what it carries goes over a socket of the host's that a guest process made. That process is one
 * of the network the packet came from, as far as there is one. What comes back is made a packet again
 * and comes in as from a device, through the same rules, so what was translated is translated back and
 * what no rule lets in stays out.
 *
 * The sockets are used as those of the guest's programs are: the kernel's process has them, sends with
 * them, and is refused the host's own services as for any program. Who made one may end before it.
 *
 * TCP, UDP and echo requests are carried, over IPv4 and IPv6, as those are what the host gives a
 * program sockets for. The connections of TCP are in forward_tcp.c. Questions for names go to who
 * answers names (names.c).
 *
 * It is the same the other way round: who comes to a port of the computer's that a container published
 * comes to that container as packets, by the rule that Docker or the like made for the port, and has
 * its own address there (hosted_tcp_takes()). A datagram to such a port has no connection that would
 * have to end here: it goes on as it came, and the answer leaves by the socket that has the port
 * (datagram.c).
 *
 * A flow of datagrams has no end that anybody says, so it ends after it was quiet, as an entry of the
 * kernel's own connection tracking does.
 */

#include <linux/icmp.h>
#include <linux/icmpv6.h>
#include <linux/inetdevice.h>
#include <linux/init.h>
#include <linux/ip.h>
#include <linux/ipv6.h>
#include <linux/jhash.h>
#include <linux/mm.h>
#include <linux/math64.h>
#include <linux/netdevice.h>
#include <linux/netfilter.h>
#include <linux/nsproxy.h>
#include <linux/rhashtable.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/slab.h>
#include <linux/tcp.h>
#include <linux/udp.h>
#include <linux/unaligned.h>
#include <linux/xarray.h>
#include <net/addrconf.h>
#include <net/checksum.h>
#include <net/dsfield.h>
#include <net/dst.h>
#include <net/icmp.h>
#include <net/ip.h>
#include <net/ip6_checksum.h>
#include <net/ip6_route.h>
#include <net/ip_fib.h>
#include <net/ipv6.h>
#include <net/route.h>
#include <net/udp.h>
#if IS_ENABLED(CONFIG_NF_CONNTRACK)
#include <net/netfilter/nf_conntrack.h>
#endif

#include <asm/host.h>

#include "forward.h"
#include "link.h"
#include "names.h"
#include "network.h"

/* The longest datagram there is, and how many one flow takes at a time. */
#define LONGEST		65535
#define AT_A_TIME	64
/* As many flows as the kernel follows at most, which is more than a host gives ports. */
#define FLOWS_MOST	65536
/* When a flow is over, as connection tracking has it: one nobody answered, and one with answers. */
#define QUIET		(30 * HZ)
#define QUIET_ANSWERED	(120 * HZ)

static const struct rhashtable_params flow_params = {
	.head_offset		= offsetof(struct hosted_flow, node),
	.key_offset		= offsetof(struct hosted_flow, key),
	.key_len		= sizeof(struct hosted_ends),
	.max_size		= FLOWS_MOST,
	.automatic_shrinking	= true,
};

static struct rhashtable flows;

/* The flows by the host's numbers. The interrupt holds its lock while it looks at one. */
static DEFINE_XARRAY_FLAGS(carried, XA_FLAGS_LOCK_IRQ);

/* Room for one datagram, made with the first flow that needs it. */
static DEFINE_SPINLOCK(room_lock);
static void *room;

/*
 * The way to other computers: a route over the host's network, whose device the kernel never hears of
 * (network.c). A connection is ended here and datagrams go out by the host's own socket, so no packet
 * is too long for it.
 */
static struct dst_metrics way_metrics = {
	.metrics = {
		[RTAX_LOCK - 1]	= 1 << RTAX_MTU,
		[RTAX_MTU - 1]	= LONGEST,
	},
	.refcnt = REFCOUNT_INIT(1),
};
static struct dst_entry __rcu *ways[2];	/* for IPv4 and for IPv6 */
static DEFINE_SPINLOCK(ways_lock);

static int leaves(struct net *net, struct sock *sk, struct sk_buff *skb);

/* The host's network that the way leads over, which is also where answers come from. */
static struct net_device *outside(bool ipv6)
{
	static const struct in6_addr any;

	return hosted_network_device(&any, ipv6);
}

static struct dst_entry *new_way(struct net_device *device, bool ipv6)
{
	struct dst_entry *way;
	struct rt6_info *v6;
	struct rtable *v4;

	if (ipv6) {
		v6 = ip6_dst_alloc(&init_net, device, DST_NOXFRM);
		if (!v6)
			return NULL;
		v6->rt6i_flags = RTF_UP;
		way = &v6->dst;
		way->input = ip6_forward;
	} else {
		v4 = rt_dst_alloc(device, 0, RTN_UNICAST, true);
		if (!v4)
			return NULL;
		v4->rt_is_input = 1;
		way = &v4->dst;
		way->input = ip_forward;
	}
	way->output = leaves;
	/* It lets go of them when it goes, and they stay. */
	refcount_inc(&way_metrics.refcnt);
	dst_init_metrics(way, way_metrics.metrics, true);
	return way;
}

/* The way there now, or NULL while the host has no network. Under rcu_read_lock(). */
static struct dst_entry *way_out(bool ipv6)
{
	struct net_device *device = outside(ipv6);
	struct dst_entry *way = rcu_dereference(ways[ipv6]), *old;

	if (!device || (way && way->dev == device))
		return device ? way : NULL;
	way = new_way(device, ipv6);
	if (!way)
		return NULL;
	spin_lock_bh(&ways_lock);
	old = rcu_replace_pointer(ways[ipv6], way, lockdep_is_held(&ways_lock));
	spin_unlock_bh(&ways_lock);
	/* Whoever has it now without a hold on it keeps it until it let go of RCU. */
	dst_release(old);
	return way;
}

static void take_way(struct sk_buff *skb, bool ipv6)
{
	struct dst_entry *way = way_out(ipv6);

	if (!way)
		return;
	skb_dst_drop(skb);
	skb_dst_set_noref(skb, way);
}

enum skb_drop_reason __real_ip_route_input_noref(struct sk_buff *skb, __be32 daddr, __be32 saddr,
						 dscp_t dscp, struct net_device *dev);
enum skb_drop_reason __wrap_ip_route_input_noref(struct sk_buff *skb, __be32 daddr, __be32 saddr,
						 dscp_t dscp, struct net_device *dev);

/*
 * The kernel's own answer to where a packet goes that came to the guest. It says that no network is
 * there, and not that the guest does not forward, only where the guest forwards and has no route.
 */
enum skb_drop_reason __wrap_ip_route_input_noref(struct sk_buff *skb, __be32 daddr, __be32 saddr,
						 dscp_t dscp, struct net_device *dev)
{
	enum skb_drop_reason reason = __real_ip_route_input_noref(skb, daddr, saddr, dscp, dev);
	struct flowi4 flow = {
		.flowi4_iif = dev->ifindex,
		.flowi4_mark = skb->mark,
		.flowi4_dscp = dscp,
		.daddr = daddr,
		.saddr = saddr,
	};
	struct in_device *in;
	u32 tag = 0;

	if (reason || !net_eq(dev_net(dev), &init_net) || skb->protocol != htons(ETH_P_IP) ||
	    !skb_dst(skb) || skb_dst(skb)->error != ENETUNREACH)
		return reason;
	guard(rcu)();
	in = __in_dev_get_rcu(dev);
	/* One that says it is from elsewhere than it came goes nowhere. */
	if (in && hosted_rules_leave4(&init_net, &flow) &&
	    fib_validate_source(skb, saddr, daddr, dscp, 0, dev, in, &tag) >= 0)
		take_way(skb, false);
	return reason;
}

void __real_ip6_route_input(struct sk_buff *skb);
void __wrap_ip6_route_input(struct sk_buff *skb);

void __wrap_ip6_route_input(struct sk_buff *skb)
{
	const int near = IPV6_ADDR_LOOPBACK | IPV6_ADDR_LINKLOCAL | IPV6_ADDR_MULTICAST;
	const struct ipv6hdr *ip = ipv6_hdr(skb);
	struct flowi6 flow = {
		.flowi6_iif = skb->dev->ifindex,
		.flowi6_mark = skb->mark,
		.flowi6_proto = ip->nexthdr,
		.daddr = ip->daddr,
		.saddr = ip->saddr,
	};
	int from, to;

	__real_ip6_route_input(skb);
	if (!net_eq(dev_net(skb->dev), &init_net) || skb_dst(skb)->error != -ENETUNREACH ||
	    !READ_ONCE(init_net.ipv6.devconf_all->forwarding))
		return;
	from = ipv6_addr_type(&flow.saddr);
	to = ipv6_addr_type(&flow.daddr);
	if (!(from & IPV6_ADDR_UNICAST) || !(to & IPV6_ADDR_UNICAST) || ((from | to) & near))
		return;
	guard(rcu)();
	if (hosted_rules_leave6(&init_net, &flow))
		take_way(skb, true);
}

/* Where among the guest's networks a packet goes that came in, or NULL when it is for none of them. */
static struct dst_entry *way_in(struct net *net, const struct sk_buff *skb)
{
	struct dst_entry *way;
	struct rtable *v4;

	if (skb->protocol == htons(ETH_P_IPV6)) {
		struct flowi6 flow = {
			.flowi6_iif = skb->dev->ifindex,
			.flowi6_mark = skb->mark,
			.flowi6_proto = ipv6_hdr(skb)->nexthdr,
			.daddr = ipv6_hdr(skb)->daddr,
		};

		way = ip6_route_output(net, NULL, &flow);
		/* What nobody of the guest's networks asked for is still for the guest itself. */
		if (way->error || !(ipv6_addr_type(&flow.daddr) & IPV6_ADDR_UNICAST) ||
		    (dst_rt6_info(way)->rt6i_flags & (RTF_LOCAL | RTF_ANYCAST))) {
			dst_release(way);
			return NULL;
		}
		return way;
	}
	v4 = ip_route_output_key(net, &(struct flowi4){
		.flowi4_iif = skb->dev->ifindex,
		.flowi4_mark = skb->mark,
		.flowi4_dscp = ip4h_dscp(ip_hdr(skb)),
		.daddr = ip_hdr(skb)->daddr,
	});
	if (IS_ERR(v4))
		return NULL;
	if (v4->rt_type != RTN_UNICAST) {
		ip_rt_put(v4);
		return NULL;
	}
	return &v4->dst;
}

/* A packet from the other computer has passed the rules for what comes in, translated back by then. */
static int enters(struct net *net, struct sock *sk, struct sk_buff *skb)
{
	struct dst_entry *way = way_in(net, skb);

	if (!way) {
		kfree_skb(skb);
		return 0;
	}
	skb_dst_set(skb, way);
	return skb->protocol == htons(ETH_P_IPV6) ? ip6_forward(skb) : ip_forward(skb);
}

/* Makes the packet one that came just now. Whether it did: there may be no network by now. */
static bool came_in(struct sk_buff *skb, bool ipv6, bool itself)
{
	bool whole = skb->ignore_df;

	skb_orphan(skb);
	skb_scrub_packet(skb, true);
	/* A datagram of IPv6 that is too long for the guest's network goes on in pieces. */
	skb->ignore_df = whole;
	skb->priority = 0;
	skb->protocol = htons(ipv6 ? ETH_P_IPV6 : ETH_P_IP);
	skb->dev = itself ? init_net.loopback_dev : outside(ipv6);
	if (!skb->dev)
		return false;
	skb->skb_iif = skb->dev->ifindex;
	if (ipv6) {
		memset(IP6CB(skb), 0, sizeof(*IP6CB(skb)));
		IP6CB(skb)->iif = skb->skb_iif;
		IP6CB(skb)->nhoff = offsetof(struct ipv6hdr, nexthdr);
	} else {
		memset(IPCB(skb), 0, sizeof(*IPCB(skb)));
		IPCB(skb)->iif = skb->skb_iif;
	}
	return true;
}

void hosted_forward_enters(struct sk_buff *skb, bool ipv6, bool itself)
{
	guard(rcu)();
	if (!came_in(skb, ipv6, itself)) {
		kfree_skb(skb);
		return;
	}
	NF_HOOK(ipv6 ? NFPROTO_IPV6 : NFPROTO_IPV4, NF_INET_PRE_ROUTING, &init_net, NULL, skb,
		skb->dev, NULL, enters);
}

struct sk_buff *hosted_forward_answer(const struct hosted_ends *ends, const struct in6_addr *from,
				      u8 protocol, u8 hops, unsigned int length)
{
	unsigned int head = hosted_head_length(ends);
	struct sk_buff *skb;
	struct ipv6hdr *v6;
	struct iphdr *v4;

	if (head + length > LONGEST)
		return NULL;
	skb = alloc_skb(LL_MAX_HEADER + head + length, GFP_ATOMIC | __GFP_NOWARN);
	if (!skb)
		return NULL;
	skb_reserve(skb, LL_MAX_HEADER);
	skb_reset_network_header(skb);
	from = from ?: &ends->there;
	if (ends->ipv6) {
		v6 = skb_put_zero(skb, head);
		v6->version = 6;
		v6->payload_len = htons(length);
		v6->nexthdr = protocol;
		v6->hop_limit = hops;
		v6->saddr = *from;
		v6->daddr = ends->here;
	} else {
		v4 = skb_put_zero(skb, head);
		v4->version = 4;
		v4->ihl = head / 4;
		v4->tot_len = htons(head + length);
		v4->ttl = hops;
		v4->protocol = protocol;
		v4->saddr = from->s6_addr32[0];
		v4->daddr = ends->here.s6_addr32[0];
		/* It may go on in pieces. */
		__ip_select_ident(&init_net, v4, 1);
		ip_send_check(v4);
	}
	skb_set_transport_header(skb, head);
	skb_put(skb, length);
	return skb;
}

void hosted_forward_sum(struct sk_buff *skb, bool ipv6, u8 protocol, unsigned int at)
{
	unsigned int length = skb->len - skb_transport_offset(skb);
	__sum16 *sum = (__sum16 *)(skb_transport_header(skb) + at);

	if (ipv6)
		*sum = ~csum_ipv6_magic(&ipv6_hdr(skb)->saddr, &ipv6_hdr(skb)->daddr, length,
					protocol, 0);
	else
		*sum = ~csum_tcpudp_magic(ip_hdr(skb)->saddr, ip_hdr(skb)->daddr, length,
					  protocol, 0);
	skb->ip_summed = CHECKSUM_PARTIAL;
	skb->csum_start = skb_transport_header(skb) - skb->head;
	skb->csum_offset = at;
}

bool hosted_forwards(bool ipv6)
{
	return ipv6 ? READ_ONCE(init_net.ipv6.devconf_all->forwarding) :
		      IPV4_DEVCONF_ALL_RO(&init_net, FORWARDING);
}

/*
 * The guest's address that somebody came to, for the rules: the socket's, or for one that is at all of
 * them any that other computers could know.
 */
static bool find_here(const struct sock *sk, struct hosted_ends *ends)
{
	struct net_device *device;

	if (ends->ipv6) {
		ends->here = sk->sk_v6_rcv_saddr;
		return !ipv6_addr_any(&ends->here) ||
		       !ipv6_dev_get_saddr(&init_net, NULL, &ends->there, 0, &ends->here);
	}
	ends->here.s6_addr32[0] = inet_sk(sk)->inet_rcv_saddr;
	if (ends->here.s6_addr32[0])
		return true;
	device = outside(false);
	if (!device)
		return false;
	ends->here.s6_addr32[0] = inet_select_addr(device, 0, RT_SCOPE_UNIVERSE);
	return ends->here.s6_addr32[0];
}

bool hosted_forward_comes(const struct sock *sk, const struct hosted_address *from, u8 protocol,
			  struct hosted_ends *ends)
{
	*ends = (struct hosted_ends){
		.here_port = htons(inet_sk(sk)->inet_num),
		.there_port = htons(from->port),
		.protocol = protocol,
		.ipv6 = from->ipv6,
	};
	if (!net_eq(sock_net(sk), &init_net))
		return false;
	/*
	 * A program of this computer comes from an address that means something else to a container, which
	 * would answer itself. It has the computer's own there.
	 */
	if (hosted_is_loopback(from)) {
		if (!hosted_network_address(&ends->there, ends->ipv6))
			return false;
	} else {
		memcpy(&ends->there, from->bytes, ends->ipv6 ? sizeof(ends->there) : sizeof(__be32));
		/* So does one that is known on its own network only. */
		if (ends->ipv6 && (ipv6_addr_type(&ends->there) & IPV6_ADDR_LINKLOCAL))
			return false;
	}
	return find_here(sk, ends);
}

/* Where the rules lead the packet on to that came as `ends` says, or NULL when it stays. */
static struct dst_entry *way_on(const struct sk_buff *skb, const struct hosted_ends *ends)
{
	bool other = ends->ipv6 ? !ipv6_addr_equal(&ipv6_hdr(skb)->daddr, &ends->here) :
				  ip_hdr(skb)->daddr != ends->here.s6_addr32[0];

	return other && skb->dev ? way_in(&init_net, skb) : NULL;
}

/* A datagram from the other side of `ends`. */
static struct sk_buff *datagram(const struct hosted_ends *ends, const void *bytes,
				unsigned int length)
{
	struct sk_buff *skb = hosted_forward_answer(ends, NULL, IPPROTO_UDP, 64,
						    sizeof(struct udphdr) + length);
	struct udphdr *udp;

	if (!skb)
		return NULL;
	udp = udp_hdr(skb);
	udp->source = ends->there_port;
	udp->dest = ends->here_port;
	udp->len = htons(sizeof(*udp) + length);
	memcpy(udp + 1, bytes, length);
	hosted_forward_sum(skb, ends->ipv6, IPPROTO_UDP, offsetof(struct udphdr, check));
	skb->ignore_df = ends->ipv6;
	return skb;
}

struct sk_buff *hosted_forward_datagram(const struct hosted_ends *ends, bool itself,
					const void *bytes, unsigned int length)
{
	struct sk_buff *skb = datagram(ends, bytes, length);
	struct dst_entry *way;

	if (!skb)
		return NULL;
	guard(rcu)();
	if (!came_in(skb, ends->ipv6, itself)) {
		kfree_skb(skb);
		return ERR_PTR(-ENETDOWN);
	}
	if (nf_hook(ends->ipv6 ? NFPROTO_IPV6 : NFPROTO_IPV4, NF_INET_PRE_ROUTING, &init_net, NULL,
		    skb, skb->dev, NULL, enters) != 1)
		return NULL;
	way = way_on(skb, ends);
	if (way)
		skb_dst_set(skb, way);
	else
		nf_reset_ct(skb);
	return skb;
}

void hosted_forward_goes(struct sk_buff *skb)
{
	guard(rcu)();
	if (skb->protocol == htons(ETH_P_IPV6))
		ip6_forward(skb);
	else
		ip_forward(skb);
}

bool hosted_forward_leads(const struct hosted_ends *ends, bool itself)
{
	struct dst_entry *way = NULL;
	struct sk_buff *skb;
	struct tcphdr *tcp;
	bool ipv6 = ends->ipv6;

	/* The rules are asked with a first packet, which goes nowhere. */
	skb = hosted_forward_answer(ends, NULL, IPPROTO_TCP, 64, sizeof(*tcp));
	if (!skb)
		return false;
	tcp = tcp_hdr(skb);
	memset(tcp, 0, sizeof(*tcp));
	tcp->source = ends->there_port;
	tcp->dest = ends->here_port;
	tcp->doff = sizeof(*tcp) / 4;
	tcp->syn = 1;
	hosted_forward_sum(skb, ipv6, IPPROTO_TCP, offsetof(struct tcphdr, check));
	guard(rcu)();
	local_bh_disable();
	/* Where a rule takes the packet away, whoever sent it has no connection, and so nobody does here. */
	if (came_in(skb, ipv6, itself) &&
	    nf_hook(ipv6 ? NFPROTO_IPV6 : NFPROTO_IPV4, NF_INET_PRE_ROUTING, &init_net, NULL, skb,
		    skb->dev, NULL, enters) != 1)
		skb = NULL;
	if (skb)
		way = way_on(skb, ends);
	local_bh_enable();
	dst_release(way);
	kfree_skb(skb);
	return way;
}

/* The sum of ICMP over `length` bytes, which is made here as every rule may look at it. */
static void sum_icmp(struct sk_buff *skb, bool ipv6, unsigned int length)
{
	struct icmphdr *icmp = icmp_hdr(skb);
	__wsum partial;

	icmp->checksum = 0;
	partial = csum_partial(icmp, length, 0);
	if (ipv6)
		icmp->checksum = csum_ipv6_magic(&ipv6_hdr(skb)->saddr, &ipv6_hdr(skb)->daddr,
						 length, IPPROTO_ICMPV6, partial);
	else
		icmp->checksum = csum_fold(partial);
}

/*
 * Tells the guest's side what `from` said of the packet it sent to `there`, in ICMP's words for
 * the kind of address. The packet was `protocol`'s, and `sent` are the first eight bytes of that.
 */
static void put_error(const struct hosted_ends *ends, const struct in6_addr *from, u8 type, u8 code,
		      __be32 more, u8 hops, const void *sent)
{
	unsigned int head = hosted_head_length(ends), length = sizeof(struct icmphdr) + head + 8;
	struct sk_buff *skb;
	struct icmphdr *icmp;
	struct ipv6hdr *v6;
	struct iphdr *v4;

	skb = hosted_forward_answer(ends, from, ends->ipv6 ? IPPROTO_ICMPV6 : IPPROTO_ICMP, hops,
				    length);
	if (!skb)
		return;
	icmp = icmp_hdr(skb);
	memset(icmp, 0, length);
	icmp->type = type;
	icmp->code = code;
	icmp->un.gateway = more;
	if (ends->ipv6) {
		v6 = (struct ipv6hdr *)(icmp + 1);
		v6->version = 6;
		v6->payload_len = htons(8);
		v6->nexthdr = ends->protocol;
		v6->hop_limit = 1;
		v6->saddr = ends->here;
		v6->daddr = ends->there;
	} else {
		v4 = (struct iphdr *)(icmp + 1);
		v4->version = 4;
		v4->ihl = head / 4;
		v4->tot_len = htons(head + 8);
		v4->ttl = 1;
		v4->protocol = ends->protocol;
		v4->saddr = ends->here.s6_addr32[0];
		v4->daddr = ends->there.s6_addr32[0];
		ip_send_check(v4);
	}
	memcpy((u8 *)(icmp + 1) + head, sent, 8);
	sum_icmp(skb, ends->ipv6, length);
	hosted_forward_enters(skb, ends->ipv6, false);
}

void hosted_forward_refuse(const struct hosted_ends *ends, int error, const void *sent)
{
	u8 code;

	switch (error) {
	case ECONNREFUSED:
		code = ends->ipv6 ? ICMPV6_PORT_UNREACH : ICMP_PORT_UNREACH;
		break;
	case EPERM:
	case EACCES:
		code = ends->ipv6 ? ICMPV6_ADM_PROHIBITED : ICMP_PKT_FILTERED;
		break;
	case EHOSTUNREACH:
	case EHOSTDOWN:
		code = ends->ipv6 ? ICMPV6_ADDR_UNREACH : ICMP_HOST_UNREACH;
		break;
	case ENETUNREACH:
	case ENETDOWN:
	case EADDRNOTAVAIL:
		code = ends->ipv6 ? ICMPV6_NOROUTE : ICMP_NET_UNREACH;
		break;
	case EPROTONOSUPPORT:
		/* The packet's own protocol, which IPv6 says otherwise. */
		if (ends->ipv6) {
			put_error(ends, NULL, ICMPV6_PARAMPROB, ICMPV6_UNK_NEXTHDR,
				  htonl(offsetof(struct ipv6hdr, nexthdr)), 64, sent);
			return;
		}
		code = ICMP_PROT_UNREACH;
		break;
	default:
		/* Such a packet was lost, and only the log says so. */
		if (error && error != ETIMEDOUT)
			pr_info_ratelimited("forward: the host gave up a packet of protocol %u: error %d\n",
					    ends->protocol, error);
		return;
	}
	put_error(ends, NULL, ends->ipv6 ? ICMPV6_DEST_UNREACH : ICMP_DEST_UNREACH, code, 0, 64,
		  sent);
}

void hosted_flow_put(struct hosted_flow *flow)
{
	if (refcount_dec_and_test(&flow->users))
		kfree_rcu(flow, rcu);
}

void hosted_flow_look(struct hosted_flow *flow)
{
	refcount_inc(&flow->users);
	if (!queue_work(system_bh_wq, &flow->news))
		hosted_flow_put(flow);
}

void hosted_forward_came(unsigned long link)
{
	struct hosted_flow *flow;
	unsigned long flags;

	xa_lock_irqsave(&carried, flags);
	flow = xa_load(&carried, link);
	if (flow)
		hosted_flow_look(flow);
	xa_unlock_irqrestore(&carried, flags);
}

void hosted_flow_end(struct hosted_flow *flow)
{
	if (test_and_set_bit(0, &flow->over))
		return;
	/* What comes from here on begins another. The table's hold is the work's now. */
	rhashtable_remove_fast(&flows, &flow->node, flow_params);
	queue_work(system_unbound_wq, &flow->end);
}

/* After how many ms of the flow that was, or -1. */
static long after(const struct hosted_flow *flow, u64 at)
{
	return at ? (long)div_u64(at - flow->began, NSEC_PER_MSEC) : -1;
}

/* A connection of which nobody heard anything, and nobody was told why, is told of in the log. */
static void note_lost(const struct hosted_flow *flow)
{
	unsigned long state = flow->link ? hosted_host->link_state(flow->link) : 0;

	if (flow->answered || (flow->finished && flow->shut) || flow->error == ECONNREFUSED ||
	    flow->error == EHOSTUNREACH || flow->error == ENETUNREACH)
		return;
	pr_info_ratelimited("forward: a connection came to nothing after %ld ms: error %d, the host's state %#lx, asked %ld, made %ld, first packet given %ld (%u times), accepted %ld, taken %ld, bytes out %ld\n",
			    after(flow, ktime_get_ns()), flow->error, state,
			    after(flow, flow->asked), after(flow, flow->made),
			    after(flow, flow->handed), flow->first_packets,
			    after(flow, flow->accepts), after(flow, flow->taken),
			    after(flow, flow->out));
}

static void end_flow(struct work_struct *work)
{
	struct hosted_flow *flow = container_of(work, struct hosted_flow, end);

	/* What may still give it a link, or look at what it has. */
	flush_work(&flow->start);
	timer_shutdown_sync(&flow->idle);
	if (flow->link)
		xa_erase_irq(&carried, flow->link);
	flush_work(&flow->news);
	spin_lock_bh(&flow->lock);
	flow->open = false;
	__skb_queue_purge(&flow->held);
	kfree_skb(flow->last);
	flow->last = NULL;
	spin_unlock_bh(&flow->lock);
	if (flow->key.protocol == IPPROTO_TCP) {
		note_lost(flow);
		hosted_tcp_let_go(flow);
	}
	if (flow->link)
		hosted_host->link_close(flow->link);
	hosted_flow_put(flow);
}

/* The flow was quiet, or another time is meant by now. */
static void quiet(struct timer_list *timer)
{
	struct hosted_flow *flow = timer_container_of(flow, timer, idle);
	unsigned long until;

	if (flow->key.protocol == IPPROTO_TCP) {
		hosted_flow_look(flow);
		return;
	}
	until = READ_ONCE(flow->used) + (READ_ONCE(flow->answered) ? QUIET_ANSWERED : QUIET);
	if (time_before(jiffies, until))
		mod_timer(&flow->idle, until);
	else
		hosted_flow_end(flow);
}

/* Whether the network has the address for itself. */
static bool has_address(struct net *net, const struct in6_addr *address, bool ipv6)
{
	return ipv6 ? ipv6_chk_addr(net, address, NULL, 0) :
		      inet_addr_type(net, address->s6_addr32[0]) == RTN_LOCAL;
}

/*
 * A thread of a process whose host process is to make the socket: one in the network that has the
 * address, and otherwise any of the guest's own. 0: there is none.
 */
static unsigned long thread_at(const struct in6_addr *address, bool ipv6)
{
	const struct net *without = NULL;
	struct task_struct *process;
	unsigned long thread, any = 0;
	struct net *net;
	bool found;

	guard(rcu)();
	for_each_process(process) {
		thread = READ_ONCE(process->thread.guest);
		if (!thread)
			continue;
		found = false;
		task_lock(process);
		net = process->nsproxy ? process->nsproxy->net_ns : NULL;
		if (net && net_eq(net, &init_net)) {
			any = any ?: thread;
		} else if (net && net != without) {
			found = has_address(net, address, ipv6);
			without = net;
		}
		task_unlock(process);
		if (found)
			return thread;
	}
	return any;
}

static int make_room(void)
{
	void *pages;

	if (READ_ONCE(room))
		return 0;
	pages = (void *)__get_free_pages(GFP_KERNEL, get_order(LONGEST));
	if (!pages)
		return -ENOMEM;
	if (cmpxchg(&room, NULL, pages))
		free_pages((unsigned long)pages, get_order(LONGEST));
	return 0;
}

struct hosted_address hosted_forward_there(const struct hosted_ends *ends)
{
	struct hosted_address to = {
		.port = ntohs(ends->there_port),
		.ipv6 = ends->ipv6,
	};

	memcpy(to.bytes, &ends->there, sizeof(to.bytes));
	return to;
}

/* Asks for the host's socket. What is held stays so until it is there. */
static long open_link(struct hosted_flow *flow, unsigned long thread)
{
	struct hosted_address to = hosted_forward_there(&flow->key);

	switch (flow->key.protocol) {
	case IPPROTO_TCP:
		if (to.port == HOSTED_NAMES_PORT)
			return hosted_host->names_open(thread, false);
		return hosted_host->forward_open(thread, &to, HOSTED_FORWARD_CONNECTION);
	case IPPROTO_UDP:
		return hosted_host->forward_open(thread, &to, HOSTED_FORWARD_DATAGRAMS);
	default:
		return hosted_host->forward_open(thread, &to, HOSTED_FORWARD_ECHOES);
	}
}

/* Off the packet's own way: this looks at other tasks, and makes what the first of a kind needs. */
static void start_flow(struct work_struct *work)
{
	struct hosted_flow *flow = container_of(work, struct hosted_flow, start);
	bool tcp = flow->key.protocol == IPPROTO_TCP;
	unsigned long thread;
	long link = 0;

	if (test_bit(0, &flow->over))
		goto put;
	if (tcp ? hosted_tcp_ready() : make_room())
		goto end;
	thread = thread_at(&flow->whose, flow->key.ipv6);
	if (!thread)
		goto end;
	link = open_link(flow, thread);
	flow->asked = ktime_get_ns();
	/* The process has ended meanwhile, and nobody was asked. */
	if (link == -EACCES)
		link = 0;
	if (link <= 0)
		goto end;
	flow->link = link;
	if (hosted_flow_follow(flow))
		goto end;
	goto put;
end:
	local_bh_disable();
	if (tcp)
		hosted_tcp_refused(flow, link < 0 ? -link : 0);
	local_bh_enable();
	hosted_flow_end(flow);
put:
	hosted_flow_put(flow);
}

struct hosted_flow *hosted_flow_find(const struct hosted_ends *key)
{
	return rhashtable_lookup_fast(&flows, key, flow_params);
}

static void look_at_flow(struct work_struct *work);

int hosted_flow_follow(struct hosted_flow *flow)
{
	int error = xa_err(xa_store_irq(&carried, flow->link, flow, GFP_KERNEL));

	if (error)
		return error;
	/* It may have ended meanwhile, and was not there to be taken out. */
	smp_mb();
	if (test_bit(0, &flow->over))
		xa_erase_irq(&carried, flow->link);
	/* What there was to hear before is heard now. */
	hosted_flow_look(flow);
	return 0;
}

/* Who sent the packet, before a rule gave it another address. */
static struct in6_addr first_of(const struct sk_buff *skb, const struct hosted_ends *ends)
{
#if IS_ENABLED(CONFIG_NF_CONNTRACK)
	enum ip_conntrack_info info;
	const struct nf_conn *known = nf_ct_get(skb, &info);

	if (known)
		return known->tuplehash[IP_CT_DIR_ORIGINAL].tuple.src.u3.in6;
#endif
	return ends->here;
}

/* One that the table and the caller are to hold. */
static struct hosted_flow *new_flow(const struct hosted_ends *key, gfp_t how)
{
	struct hosted_flow *flow = kzalloc(sizeof(*flow), how);

	if (!flow)
		return NULL;
	flow->key = *key;
	refcount_set(&flow->users, 2);
	spin_lock_init(&flow->lock);
	__skb_queue_head_init(&flow->held);
	INIT_WORK(&flow->start, start_flow);
	INIT_WORK(&flow->news, look_at_flow);
	INIT_WORK(&flow->end, end_flow);
	timer_setup(&flow->idle, quiet, 0);
	flow->used = jiffies;
	flow->began = ktime_get_ns();
	return flow;
}

struct hosted_flow *hosted_flow_take(const struct hosted_ends *key, unsigned long link)
{
	struct hosted_flow *flow = new_flow(key, GFP_KERNEL);

	if (!flow)
		return NULL;
	flow->link = link;
	flow->open = true;
	if (rhashtable_lookup_insert_fast(&flows, &flow->node, flow_params)) {
		kfree(flow);
		return NULL;
	}
	return flow;
}

struct hosted_flow *hosted_flow_begin(const struct hosted_ends *key, struct sk_buff **skb)
{
	struct hosted_flow *flow = hosted_flow_find(key), *other;

	if (flow)
		return flow;
	/* The caller's hold is the one of the work that starts it. */
	flow = new_flow(key, GFP_ATOMIC | __GFP_NOWARN);
	if (!flow)
		return NULL;
	flow->whose = first_of(*skb, key);
	__skb_queue_tail(&flow->held, *skb);
	flow->held_bytes = (*skb)->len;
	other = rhashtable_lookup_get_insert_fast(&flows, &flow->node, flow_params);
	if (other) {
		__skb_unlink(*skb, &flow->held);
		kfree(flow);
		return IS_ERR(other) ? NULL : other;
	}
	/* The packet waits here now, and nothing else that came with it does. */
	skb_dst_drop(*skb);
	nf_reset_ct(*skb);
	*skb = NULL;
	if (key->protocol != IPPROTO_TCP)
		mod_timer(&flow->idle, jiffies + QUIET);
	queue_work(system_unbound_wq, &flow->start);
	return flow;
}

/* Where what follows the header of UDP or of an echo request begins: both have eight bytes. */
#define BODY(skb)	(skb_transport_offset(skb) + 8)

/* Who a held packet is from and to. Its header is there. */
static void ends_of(const struct sk_buff *skb, const struct hosted_flow *flow,
		    struct hosted_ends *ends)
{
	*ends = flow->key;
	if (ends->ipv6)
		ends->there = ipv6_hdr(skb)->daddr;
	else
		ends->there.s6_addr32[0] = ip_hdr(skb)->daddr;
	if (ends->protocol == IPPROTO_UDP)
		ends->there_port = udp_hdr(skb)->dest;
}

int hosted_forward_send(unsigned long link, struct sk_buff *skb, const struct hosted_address *to)
{
	unsigned int length = skb->len - BODY(skb), piece = length, done = HOSTED_SENT_OF(skb);
	const u8 *bytes = skb->data + BODY(skb);
	int error;

	if (skb_is_gso(skb))
		piece = skb_shinfo(skb)->gso_size ?: length;
	do {
		error = hosted_host->datagram_send(0, link, to, bytes + done,
						   min(piece, length - done));
		if (error)
			break;
		done += min(piece, length - done);
	} while (done < length);
	HOSTED_SENT_OF(skb) = done;
	return error;
}

static int send_echo(struct hosted_flow *flow, struct sk_buff *skb, const struct hosted_address *to)
{
	struct hosted_echo echo = {
		.peer = *to,
		.sequence = ntohs(icmp_hdr(skb)->un.echo.sequence),
		.room = 2 * HOSTED_HELD_MOST,
	};

	echo.peer.port = 0;
	if (to->ipv6) {
		echo.ttl = ipv6_hdr(skb)->hop_limit;
		echo.tos = ipv6_get_dsfield(ipv6_hdr(skb));
	} else {
		echo.ttl = ip_hdr(skb)->ttl;
		echo.tos = ip_hdr(skb)->tos;
		echo.dont_fragment = !!(ip_hdr(skb)->frag_off & htons(IP_DF));
	}
	return hosted_host->echo_send(flow->link, 0, &echo, skb->data + BODY(skb),
				      skb->len - BODY(skb));
}

/*
 * Sends the packet over the host's socket. -EAGAIN: the host takes none now, and says when it does.
 * -ESTALE: this socket takes no more at all, and another would. The lock is held.
 */
static int send_out(struct hosted_flow *flow, struct sk_buff *skb)
{
	struct hosted_address to;
	struct hosted_ends ends;
	int error;

	ends_of(skb, flow, &ends);
	to = hosted_forward_there(&ends);
	if (ends.protocol == IPPROTO_UDP) {
		error = hosted_forward_send(flow->link, skb, &to);
	} else {
		error = send_echo(flow, skb, &to);
		/* Requests that nobody answered keep all the room there is. */
		if (error == -EACCES && flow->sent)
			return -ESTALE;
	}
	if (error == -EAGAIN)
		return error;
	if (error)
		hosted_forward_refuse(&ends, -error, skb_transport_header(skb));
	flow->sent = true;
	return 0;
}

/* Whether another packet waits, or is lost for want of room, as it is on any device. Lock held. */
static bool hold(struct hosted_flow *flow, struct sk_buff *skb)
{
	if (flow->held_bytes + skb->len > HOSTED_HELD_MOST)
		return false;
	skb_dst_drop(skb);
	nf_reset_ct(skb);
	__skb_queue_tail(&flow->held, skb);
	flow->held_bytes += skb->len;
	return true;
}

/*
 * What the host says of a datagram that went is about its other side, and it does not say which: so it
 * is told on only while there was one. The first datagram's header is kept for that.
 */
static void note_other(struct hosted_flow *flow, const struct sk_buff *skb)
{
	const struct sk_buff *last = flow->last;

	if (flow->several || flow->key.protocol != IPPROTO_UDP)
		return;
	if (!last) {
		flow->last = alloc_skb(BODY(skb), GFP_ATOMIC | __GFP_NOWARN);
		if (!flow->last)
			return;
		skb_put_data(flow->last, skb->data, BODY(skb));
		skb_reset_network_header(flow->last);
		skb_set_transport_header(flow->last, skb_transport_offset(skb));
		return;
	}
	flow->several = udp_hdr(last)->dest != udp_hdr(skb)->dest ||
			(flow->key.ipv6 ?
				 !ipv6_addr_equal(&ipv6_hdr(last)->daddr, &ipv6_hdr(skb)->daddr) :
				 ip_hdr(last)->daddr != ip_hdr(skb)->daddr);
}

/* A packet for a socket of the host's that sends to anyone. All of it lies together. */
static void leaves_to_anyone(struct sk_buff *skb, const struct hosted_ends *ends)
{
	struct hosted_ends key = *ends;
	struct hosted_flow *flow;
	int said;

	memset(&key.there, 0, sizeof(key.there));
	key.there_port = 0;
	HOSTED_SENT_OF(skb) = 0;
again:
	flow = hosted_flow_begin(&key, &skb);
	if (!flow)
		goto drop;
	if (!skb)
		return;
	WRITE_ONCE(flow->used, jiffies);
	spin_lock_bh(&flow->lock);
	note_other(flow, skb);
	if (!flow->open || !skb_queue_empty(&flow->held)) {
		if (hold(flow, skb))
			skb = NULL;
		said = 0;
	} else {
		said = send_out(flow, skb);
		if (said == -EAGAIN && hold(flow, skb))
			skb = NULL;
	}
	spin_unlock_bh(&flow->lock);
	if (said == -ESTALE) {
		hosted_flow_end(flow);
		goto again;
	}
drop:
	kfree_skb(skb);
}

/* A datagram that came from `from`, whose bytes are in `room`. */
static struct sk_buff *came_from(const struct hosted_flow *flow, const struct hosted_address *from,
				 unsigned int length)
{
	struct hosted_ends ends = flow->key;

	if (from->ipv6 != ends.ipv6)
		return NULL;
	memcpy(&ends.there, from->bytes, sizeof(ends.there));
	ends.there_port = htons(from->port);
	return datagram(&ends, room, length);
}

/* The answer to an echo request, whose bytes are in `room`. */
static struct sk_buff *echo_answer(const struct hosted_flow *flow, const struct hosted_echo *echo,
				   unsigned int length)
{
	struct hosted_ends ends = flow->key;
	struct icmphdr *icmp;
	struct sk_buff *skb;

	memcpy(&ends.there, echo->peer.bytes, sizeof(ends.there));
	skb = hosted_forward_answer(&ends, NULL, ends.protocol, echo->ttl ?: 64,
				    sizeof(*icmp) + length);
	if (!skb)
		return NULL;
	icmp = icmp_hdr(skb);
	memset(icmp, 0, sizeof(*icmp));
	icmp->type = ends.ipv6 ? ICMPV6_ECHO_REPLY : ICMP_ECHOREPLY;
	icmp->un.echo.id = ends.here_port;
	icmp->un.echo.sequence = htons(echo->sequence);
	memcpy(icmp + 1, room, length);
	sum_icmp(skb, ends.ipv6, sizeof(*icmp) + length);
	skb->ignore_df = ends.ipv6;
	return skb;
}

/* What another computer said of an echo request, as from it. */
static void echo_error(const struct hosted_flow *flow, const struct hosted_echo *echo)
{
	struct icmphdr request = {
		.type = flow->key.ipv6 ? ICMPV6_ECHO_REQUEST : ICMP_ECHO,
		.un.echo.id = flow->key.here_port,
		.un.echo.sequence = htons(echo->sequence),
	};
	struct hosted_ends ends = flow->key;
	struct in6_addr from;
	__be32 more = 0;

	if (ends.ipv6)
		more = htonl(echo->info);
	else if (echo->type == ICMP_DEST_UNREACH && echo->code == ICMP_FRAG_NEEDED)
		more = htonl(echo->info & 0xffff);
	memcpy(&ends.there, echo->target.bytes, sizeof(ends.there));
	memcpy(&from, echo->peer.bytes, sizeof(from));
	put_error(&ends, &from, echo->type, echo->code, more, echo->ttl ?: 64, &request);
}

/* What the host said of the datagrams to the only other side. */
static void datagram_error(struct hosted_flow *flow, int error)
{
	struct hosted_ends ends;
	u8 sent[8];

	spin_lock_bh(&flow->lock);
	if (flow->several || !flow->last) {
		spin_unlock_bh(&flow->lock);
		return;
	}
	ends_of(flow->last, flow, &ends);
	memcpy(sent, skb_transport_header(flow->last), sizeof(sent));
	spin_unlock_bh(&flow->lock);
	hosted_forward_refuse(&ends, error, sent);
}

/* Takes what came next. Whether there may be more. */
static bool take_next(struct hosted_flow *flow)
{
	bool datagrams = flow->key.protocol == IPPROTO_UDP;
	struct hosted_address from;
	struct hosted_echo echo;
	struct sk_buff *skb = NULL;
	long length;

	spin_lock_bh(&room_lock);
	if (datagrams)
		length = hosted_host->datagram_receive(flow->link, room, LONGEST, &from);
	else
		length = hosted_host->echo_receive(flow->link, &echo, room, LONGEST);
	if (length >= 0 && datagrams)
		skb = came_from(flow, &from, length);
	else if (length >= 0 && echo.type == (flow->key.ipv6 ? ICMPV6_ECHO_REPLY : ICMP_ECHOREPLY))
		skb = echo_answer(flow, &echo, length);
	spin_unlock_bh(&room_lock);
	if (length == -EAGAIN || length == -EBADF)
		return false;
	if (length < 0) {
		if (datagrams)
			datagram_error(flow, -length);
		return true;
	}
	WRITE_ONCE(flow->used, jiffies);
	WRITE_ONCE(flow->answered, true);
	if (skb)
		hosted_forward_enters(skb, flow->key.ipv6, false);
	else if (!datagrams)
		echo_error(flow, &echo);
	return true;
}

/* Sends what waited. Whether the flow goes on. */
static bool send_held(struct hosted_flow *flow)
{
	struct sk_buff *skb;
	int said = 0;

	spin_lock_bh(&flow->lock);
	flow->open = !test_bit(0, &flow->over);
	while (flow->open && (skb = __skb_dequeue(&flow->held))) {
		note_other(flow, skb);
		said = send_out(flow, skb);
		if (said) {
			__skb_queue_head(&flow->held, skb);
			break;
		}
		flow->held_bytes -= skb->len;
		kfree_skb(skb);
	}
	spin_unlock_bh(&flow->lock);
	return said != -ESTALE;
}

static void look_at_flow(struct work_struct *work)
{
	struct hosted_flow *flow = container_of(work, struct hosted_flow, news);
	unsigned long state;
	int i;

	if (test_bit(0, &flow->over))
		goto put;
	if (flow->key.protocol == IPPROTO_TCP) {
		hosted_tcp_news(flow);
		goto put;
	}
	state = hosted_host->link_state(flow->link);
	/* No process gave a socket. The next packet asks another. */
	if (state & (HOSTED_LINK_ENDED | HOSTED_LINK_BROKEN)) {
		hosted_flow_end(flow);
		goto put;
	}
	if (!(state & HOSTED_LINK_MADE))
		goto put;
	if (!send_held(flow)) {
		hosted_flow_end(flow);
		goto put;
	}
	for (i = 0; i < AT_A_TIME; i++)
		if (!take_next(flow))
			goto put;
	hosted_flow_look(flow);
put:
	hosted_flow_put(flow);
}

/* A question for a name, until it is answered: the packet that asks. */
struct asks {
	struct work_struct work;
	struct sk_buff *skb;
	struct hosted_ends ends;
	struct in6_addr whose;
};

static void drop_asks(struct asks *asks)
{
	kfree_skb(asks->skb);
	kfree(asks);
}

/* The host answered, or nobody did. */
static void name_answered(void *who, const void *answer, size_t length)
{
	struct asks *asks = who;
	struct sk_buff *skb = answer ? datagram(&asks->ends, answer, length) : NULL;

	if (skb)
		hosted_forward_enters(skb, asks->ends.ipv6, false);
	drop_asks(asks);
}

static void ask_name(struct work_struct *work)
{
	struct asks *asks = container_of(work, struct asks, work);
	unsigned long thread = thread_at(&asks->whose, asks->ends.ipv6);
	struct sk_buff *skb = asks->skb;

	/* As one that is lost on the way: who asks asks again. */
	if (!thread || hosted_names_ask_for(thread, skb->data + BODY(skb), skb->len - BODY(skb),
					    name_answered, asks))
		drop_asks(asks);
}

static void leaves_for_names(struct sk_buff *skb, const struct hosted_ends *ends)
{
	struct asks *asks = kmalloc(sizeof(*asks), GFP_ATOMIC | __GFP_NOWARN);

	if (!asks || skb_is_gso(skb)) {
		kfree(asks);
		kfree_skb(skb);
		return;
	}
	asks->whose = first_of(skb, ends);
	asks->ends = *ends;
	asks->skb = skb;
	skb_dst_drop(skb);
	nf_reset_ct(skb);
	INIT_WORK(&asks->work, ask_name);
	queue_work(system_unbound_wq, &asks->work);
}

/* Whether the bytes of UDP or ICMP are those that were sent: the host makes a new sum of them. */
static bool is_whole(struct sk_buff *skb, const struct hosted_ends *ends)
{
	unsigned int length = skb->len - skb_transport_offset(skb);
	__wsum sum;

	if (ends->protocol == IPPROTO_UDP && !udp_hdr(skb)->check)
		return !ends->ipv6;
	if (skb_csum_unnecessary(skb))
		return true;
	sum = csum_partial(skb_transport_header(skb), length, 0);
	if (ends->ipv6)
		return !csum_ipv6_magic(&ends->here, &ends->there, length, ends->protocol, sum);
	if (ends->protocol == IPPROTO_ICMP)
		return !csum_fold(sum);
	return !csum_tcpudp_magic(ends->here.s6_addr32[0], ends->there.s6_addr32[0], length,
				  ends->protocol, sum);
}

/* Whether the packet answers one that came from outside, and none of a container's own. */
static bool is_answer(const struct sk_buff *skb)
{
#if IS_ENABLED(CONFIG_NF_CONNTRACK)
	enum ip_conntrack_info info;

	return nf_ct_get(skb, &info) && CTINFO2DIR(info) == IP_CT_DIR_REPLY;
#else
	return false;
#endif
}

/* What the packet carries begins at skb_transport_header(), and is `ends->protocol`'s. */
static void carry(struct sk_buff *skb, struct hosted_ends *ends)
{
	unsigned int at = skb_transport_offset(skb), length;
	u8 echo = ends->ipv6 ? ICMPV6_ECHO_REQUEST : ICMP_ECHO;

	if (ends->protocol == IPPROTO_TCP) {
		if (!pskb_may_pull(skb, at + sizeof(struct tcphdr)))
			goto drop;
		ends->here_port = tcp_hdr(skb)->source;
		ends->there_port = tcp_hdr(skb)->dest;
		hosted_tcp_leaves(skb, ends);
		return;
	}
	if (!pskb_may_pull(skb, at + 8))
		goto drop;
	if (ends->protocol != IPPROTO_UDP &&
	    ends->protocol != (ends->ipv6 ? IPPROTO_ICMPV6 : IPPROTO_ICMP)) {
		hosted_forward_refuse(ends, EPROTONOSUPPORT, skb_transport_header(skb));
		goto drop;
	}
	/* The host is given the bytes in one piece. */
	if (skb_linearize(skb))
		goto drop;
	if (ends->protocol == IPPROTO_UDP) {
		length = ntohs(udp_hdr(skb)->len);
		if (length < sizeof(struct udphdr) || length > skb->len - at)
			goto drop;
		if (!skb_is_gso(skb) && pskb_trim(skb, at + length))
			goto drop;
		if (!is_whole(skb, ends))
			goto drop;
		ends->here_port = udp_hdr(skb)->source;
		ends->there_port = udp_hdr(skb)->dest;
		if (is_answer(skb))
			hosted_datagram_answers(skb, ends);
		else if (ends->there_port == htons(HOSTED_NAMES_PORT))
			leaves_for_names(skb, ends);
		else
			leaves_to_anyone(skb, ends);
		return;
	}
	/* Only requests have a socket of the host's. An error or an answer belongs to none. */
	if (icmp_hdr(skb)->type != echo || icmp_hdr(skb)->code || !is_whole(skb, ends))
		goto drop;
	ends->here_port = icmp_hdr(skb)->un.echo.id;
	leaves_to_anyone(skb, ends);
	return;
drop:
	kfree_skb(skb);
}

/* The packet has passed every rule there is for one that leaves, and its addresses are the last. */
static int left(struct net *net, struct sock *sk, struct sk_buff *skb)
{
	bool ipv6 = skb->protocol == htons(ETH_P_IPV6);
	struct hosted_ends ends = { .ipv6 = ipv6 };
	__be16 piece = 0;
	int at;
	u8 next;

	if (ipv6) {
		ends.here = ipv6_hdr(skb)->saddr;
		ends.there = ipv6_hdr(skb)->daddr;
		next = ipv6_hdr(skb)->nexthdr;
		at = ipv6_skip_exthdr(skb, sizeof(struct ipv6hdr), &next, &piece);
		/* The rules that follow connections have put pieces together by now. */
		if (at < 0 || piece) {
			kfree_skb(skb);
			return 0;
		}
		skb_set_transport_header(skb, at);
		ends.protocol = next;
	} else {
		if (ip_is_fragment(ip_hdr(skb)) && ip_defrag(net, skb, IP_DEFRAG_LOCAL_DELIVER))
			return 0;
		ends.here.s6_addr32[0] = ip_hdr(skb)->saddr;
		ends.there.s6_addr32[0] = ip_hdr(skb)->daddr;
		ends.protocol = ip_hdr(skb)->protocol;
		skb_set_transport_header(skb, ip_hdrlen(skb));
	}
	guard(rcu)();
	carry(skb, &ends);
	return 0;
}

static int leaves(struct net *net, struct sock *sk, struct sk_buff *skb)
{
	struct net_device *from = skb->dev, *to = skb_dst(skb)->dev;
	bool ipv6 = skb_dst(skb)->ops->family == AF_INET6;

	guard(rcu)();
	skb->dev = to;
	skb->protocol = htons(ipv6 ? ETH_P_IPV6 : ETH_P_IP);
	return NF_HOOK(ipv6 ? NFPROTO_IPV6 : NFPROTO_IPV4, NF_INET_POST_ROUTING, net, sk, skb, from,
		       to, left);
}

static int __init forward_start(void)
{
	return rhashtable_init(&flows, &flow_params);
}
/* Before a device can come up that a packet is forwarded from. */
subsys_initcall(forward_start);

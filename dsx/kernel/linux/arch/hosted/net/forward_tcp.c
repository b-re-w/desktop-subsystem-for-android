// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The TCP connections that the guest forwards (forward.c).
 *
 * The host gives a socket and no packets, so a connection of a container's ends in the guest and goes
 * on over the host's socket, byte for byte. The guest's end is one of this kernel's own TCP, which so
 * does what TCP needs: it sends again what was lost, and says how much it takes. That is as much as the
 * host's socket has room for, so a slow computer elsewhere slows the container and nothing piles up in
 * between, and the same the other way round.
 *
 * Such an end has the address of the other computer, which the guest is not to have for itself. So the
 * ends are in a network namespace of their own, which no program sees, and whose one device leads
 * back to where the guest's packets come in. It is made with the first connection, and stays.
 *
 * A connection begins with the host's: the first packet waits until the other computer answered, or
 * the container hears that it did not, and why. A container so never has a connection to nobody.
 *
 * It is the same for who comes to a port that a container published. The host has that connection
 * already, and the guest's end is the one that asks the container for its own.
 *
 * The bytes are copied once in each direction, between the packets and where the host has them, with
 * no thread in between: as the packets come, and as the host says that there is something.
 */

#include <linux/etherdevice.h>
#include <linux/icmp.h>
#include <linux/inetdevice.h>
#include <linux/ip.h>
#include <linux/ipv6.h>
#include <linux/mutex.h>
#include <linux/netdevice.h>
#include <linux/rtnetlink.h>
#include <linux/sched.h>
#include <linux/skbuff.h>
#include <linux/tcp.h>
#include <linux/uio.h>
#include <net/addrconf.h>
#include <net/inet6_hashtables.h>
#include <net/inet_hashtables.h>
#include <net/inet_timewait_sock.h>
#include <net/ip.h>
#include <net/ip6_route.h>
#include <net/ip_fib.h>
#include <net/ipv6.h>
#include <net/net_namespace.h>
#include <net/route.h>
#include <net/tcp.h>
#include <net/transp_v6.h>

#include <asm/host.h>

#include "forward.h"
#include "names.h"
#include "network.h"

/* The longest packet of IP. */
#define LONGEST		65535
/* How many connections wait to be taken at most, each for no longer than a work takes to begin. */
#define WAITING_MOST	4096
/* A connection whose first packet was answered is there within this, as TCP sends that so long. */
#define THERE_WITHIN	(64 * HZ)
/* What the packets of an end have as their mark whose other side is a program of this computer's. */
#define ITSELF		1
/* How often in one go it is looked whether the host has more. */
#define AT_A_TIME	16

/* Where the guest's ends are. All of it is there once `ready` is. */
static struct net *ends_net;
static struct net_device *way;
static struct dst_entry *arrived[2];	/* a packet is for this place, for IPv4 and for IPv6 */
static struct socket *listeners[2];
static bool ready;
static DEFINE_MUTEX(ready_lock);

/* When an end accepted, for the log (note_lost()). */
static void note_accepts(const struct sk_buff *skb)
{
	const struct tcphdr *tcp = tcp_hdr(skb);
	struct hosted_ends key = {
		.here_port = tcp->dest,
		.there_port = tcp->source,
		.protocol = IPPROTO_TCP,
		.ipv6 = skb->protocol == htons(ETH_P_IPV6),
	};
	struct hosted_flow *flow;

	if (!tcp->syn || !tcp->ack)
		return;
	if (key.ipv6) {
		key.here = ipv6_hdr(skb)->daddr;
		key.there = ipv6_hdr(skb)->saddr;
	} else {
		key.here.s6_addr32[0] = ip_hdr(skb)->daddr;
		key.there.s6_addr32[0] = ip_hdr(skb)->saddr;
	}
	guard(rcu)();
	flow = hosted_flow_find(&key);
	if (flow)
		WRITE_ONCE(flow->accepts, ktime_get_ns());
}

/* A packet from one of the ends: the other computer sent it, as far as the guest can tell. */
static netdev_tx_t send_back(struct sk_buff *skb, struct net_device *device)
{
	note_accepts(skb);
	hosted_forward_enters(skb, skb->protocol == htons(ETH_P_IPV6), skb->mark == ITSELF);
	return NETDEV_TX_OK;
}

static const struct net_device_ops way_ops = {
	.ndo_start_xmit	= send_back,
};

static void set_up_way(struct net_device *device)
{
	device->netdev_ops = &way_ops;
	device->type = ARPHRD_NONE;
	device->flags = IFF_NOARP | IFF_POINTOPOINT;
	device->priv_flags |= IFF_NO_QUEUE | IFF_NO_ADDRCONF;
	device->lltx = true;
	device->mtu = LONGEST;
	device->max_mtu = LONGEST;
	device->needed_headroom = LL_MAX_HEADER;
	/* What is left to do of a packet is done where it leaves the kernel, or never. */
	device->features = NETIF_F_SG | NETIF_F_FRAGLIST | NETIF_F_HW_CSUM | NETIF_F_HIGHDMA |
			   NETIF_F_GSO_SOFTWARE;
	device->hw_features = device->features;
}

/* Everybody is reached over the device. The configuration of networks is locked. */
static int lead_everywhere(struct net *net, struct net_device *device)
{
	struct fib_config v4 = {
		.fc_protocol	= RTPROT_KERNEL,
		.fc_scope	= RT_SCOPE_LINK,
		.fc_type	= RTN_UNICAST,
		.fc_table	= RT_TABLE_MAIN,
		.fc_oif		= device->ifindex,
		.fc_nlflags	= NLM_F_CREATE,
		.fc_nlinfo.nl_net = net,
	};
	struct fib6_config v6 = {
		.fc_table	= RT6_TABLE_MAIN,
		.fc_metric	= IP6_RT_PRIO_USER,
		.fc_ifindex	= device->ifindex,
		.fc_flags	= RTF_UP,
		.fc_protocol	= RTPROT_KERNEL,
		.fc_type	= RTN_UNICAST,
		.fc_nlinfo.nl_net = net,
	};
	struct fib_table *table = fib_new_table(net, RT_TABLE_MAIN);
	int error;

	/*
	 * No address is this network's own, and the kernel makes the table of those with the first one:
	 * without it, it takes every address for a broadcast, and an end that is bound to one
	 * (new_end()) sends from none.
	 */
	if (!table || !fib_new_table(net, RT_TABLE_LOCAL))
		return -ENOMEM;
	error = fib_table_insert(net, table, &v4, NULL);
	return error ?: ip6_route_add(&v6, GFP_KERNEL, NULL);
}

static struct dst_entry *new_arrived(struct net *net, struct net_device *device, bool ipv6)
{
	struct rt6_info *v6;
	struct rtable *v4;

	if (!ipv6) {
		v4 = rt_dst_alloc(device, RTCF_LOCAL, RTN_LOCAL, true);
		return v4 ? &v4->dst : NULL;
	}
	v6 = ip6_dst_alloc(net, device, DST_NOXFRM);
	if (!v6)
		return NULL;
	v6->rt6i_flags = RTF_UP | RTF_LOCAL;
	v6->dst.input = ip6_input;
	return &v6->dst;
}

/* The socket's functions that TCP calls. It has the socket locked then. */

static struct hosted_flow *flow_of(struct sock *sk)
{
	return READ_ONCE(sk->sk_user_data);
}

/* Bytes go from the packets to where the host has room for them. */
static int give_host(read_descriptor_t *desc, struct sk_buff *skb, unsigned int offset, size_t length)
{
	struct hosted_flow *flow = desc->arg.data;
	unsigned long room;
	void *to = hosted_host->link_space(flow->link, &room);
	int error;

	if (!room)
		return 0;
	length = min_t(size_t, length, room);
	error = skb_copy_bits(skb, offset, to, length);
	hosted_host->link_sent(flow->link, error ? 0 : length);
	if (!flow->out)
		flow->out = ktime_get_ns();
	return error ?: length;
}

/*
 * What the container sent goes to the host, as much as there is room for. The rest stays where TCP
 * counts it as not taken, and the host says when there is room again.
 */
static void take_from_guest(struct hosted_flow *flow, struct sock *sk)
{
	read_descriptor_t desc = { .arg.data = flow, .count = 1 };

	/* The host's sockets have no byte that goes before others, so that one goes in its place. */
	WRITE_ONCE(tcp_sk(sk)->urg_data, 0);
	tcp_read_sock(sk, &desc, give_host);
	if (flow->finished || !(sk->sk_shutdown & RCV_SHUTDOWN) || sk->sk_err ||
	    !skb_queue_empty(&sk->sk_receive_queue))
		return;
	flow->finished = true;
	hosted_host->link_finish(flow->link);
	/* The other side may have finished before. */
	hosted_flow_look(flow);
}

static void end_data_ready(struct sock *sk)
{
	struct hosted_flow *flow = flow_of(sk);

	if (flow)
		take_from_guest(flow, sk);
}

static void end_state_change(struct sock *sk)
{
	struct hosted_flow *flow = flow_of(sk);

	if (flow)
		hosted_flow_look(flow);
}

static void end_write_space(struct sock *sk)
{
	struct hosted_flow *flow = flow_of(sk);

	if (!flow || !sk->sk_socket || !sk_stream_is_writeable(sk))
		return;
	clear_bit(SOCK_NOSPACE, &sk->sk_socket->flags);
	hosted_flow_look(flow);
}

/* What the host has goes to the container, as much as TCP takes. Whether there may be more. */
static bool give_guest(struct hosted_flow *flow, struct sock *sk)
{
	struct msghdr message = { .msg_flags = MSG_DONTWAIT | MSG_NOSIGNAL };
	unsigned long came;
	struct kvec piece;
	int i, sent;

	for (i = 0; i < AT_A_TIME; i++) {
		piece.iov_base = (void *)hosted_host->link_waiting(flow->link, &came);
		if (!came)
			return false;
		piece.iov_len = came;
		iov_iter_kvec(&message.msg_iter, ITER_SOURCE, &piece, 1, came);
		sent = tcp_sendmsg_locked(sk, &message, came);
		hosted_host->link_taken(flow->link, max(sent, 0));
		if (sent > 0) {
			flow->answered = true;
			continue;
		}
		/*
		 * end_write_space() has it go on when the container took something, or the connection
		 * is over, which is seen next. With nothing on its way the kernel had no memory, and
		 * tells nobody when it has: TCP itself tries again after this long then.
		 */
		if (sent == -EAGAIN && tcp_rtx_and_write_queues_empty(sk))
			mod_timer(&flow->idle, jiffies + TCP_RESOURCE_PROBE_INTERVAL);
		return false;
	}
	return true;
}

static void look_at_end(struct hosted_flow *flow, struct sock *sk)
{
	unsigned long state;

	take_from_guest(flow, sk);
	if (give_guest(flow, sk)) {
		hosted_flow_look(flow);
		return;
	}
	state = hosted_host->link_state(flow->link);
	if ((state & (HOSTED_LINK_BYTES | HOSTED_LINK_ENDED)) == HOSTED_LINK_ENDED && !flow->shut &&
	    !(state & HOSTED_LINK_BROKEN)) {
		flow->shut = true;
		sk->sk_shutdown |= SEND_SHUTDOWN;
		tcp_shutdown(sk, SEND_SHUTDOWN);
	}
	if (flow->finished && flow->shut) {
		hosted_flow_end(flow);
	} else if (sk->sk_err || sk->sk_state == TCP_CLOSE ||
		   (state & (HOSTED_LINK_BYTES | HOSTED_LINK_BROKEN)) == HOSTED_LINK_BROKEN) {
		flow->reset = true;
		hosted_flow_end(flow);
	}
}

/* One that no flow is for, or no more: whoever has the other end is to hear of it. */
static void refuse_end(struct socket *sock)
{
	sock_no_linger(sock->sk);
	sock_release(sock);
}

/* The socket is the flow's end from here on. Whether it is: the flow may be over. */
static bool give_end(struct hosted_flow *flow, struct socket *sock)
{
	struct sock *sk = sock->sk;
	bool taken = false;

	lock_sock(sk);
	/* It is used where nothing may sleep, and by no task of its own. */
	sk->sk_allocation = GFP_ATOMIC;
	sk->sk_use_task_frag = false;
	/* What is sent small was sent so by the other side, whose own TCP has waited already. */
	__tcp_sock_set_nodelay(sk, true);
	write_lock_bh(&sk->sk_callback_lock);
	sk->sk_data_ready = end_data_ready;
	sk->sk_state_change = end_state_change;
	sk->sk_write_space = end_write_space;
	write_unlock_bh(&sk->sk_callback_lock);
	spin_lock_bh(&flow->lock);
	if (!test_bit(0, &flow->over) && !flow->sock) {
		WRITE_ONCE(sk->sk_user_data, flow);
		flow->sock = sock;
		flow->taken = ktime_get_ns();
		taken = true;
	}
	spin_unlock_bh(&flow->lock);
	release_sock(sk);
	/* A container that is gone without a word is found out, as nobody else asks for it. */
	if (taken)
		sock_set_keepalive(sk);
	return taken;
}

/* The host's side does what the other one does, as the container cannot ask it to. */
static void set_link(unsigned long link)
{
	hosted_host->link_set(link, HOSTED_SOCKET_NODELAY, 1);
	hosted_host->link_set(link, HOSTED_SOCKET_KEEPALIVE,
			      HOSTED_KEEPALIVE(TCP_KEEPALIVE_TIME / HZ, TCP_KEEPALIVE_INTVL / HZ,
					       TCP_KEEPALIVE_PROBES));
}

/* The guest's end of a connection is there. */
static void take_end(struct socket *sock)
{
	struct sock *sk = sock->sk;
	bool ipv6 = sk->sk_family == AF_INET6;
	struct hosted_ends key = {
		.here_port = inet_sk(sk)->inet_dport,
		.there_port = htons(inet_sk(sk)->inet_num),
		.protocol = IPPROTO_TCP,
		.ipv6 = ipv6,
	};
	struct hosted_flow *flow;

	if (ipv6) {
		key.here = sk->sk_v6_daddr;
		key.there = sk->sk_v6_rcv_saddr;
	} else {
		key.here.s6_addr32[0] = inet_sk(sk)->inet_daddr;
		key.there.s6_addr32[0] = inet_sk(sk)->inet_rcv_saddr;
	}
	rcu_read_lock();
	flow = hosted_flow_find(&key);
	if (flow && !refcount_inc_not_zero(&flow->users))
		flow = NULL;
	rcu_read_unlock();
	if (!flow) {
		refuse_end(sock);
		return;
	}
	/* What came before is looked at now. */
	if (give_end(flow, sock))
		hosted_flow_look(flow);
	else
		refuse_end(sock);
	hosted_flow_put(flow);
}

static void take_ends(struct work_struct *work)
{
	struct socket *sock;
	int i;

	for (i = 0; i < ARRAY_SIZE(listeners); i++)
		while (listeners[i] && !kernel_accept(listeners[i], &sock, O_NONBLOCK))
			take_end(sock);
}
static DECLARE_WORK(accept_work, take_ends);

/* A listener has a connection. One that nobody took yet has this function from it as well. */
static void end_came(struct sock *sk)
{
	queue_work(system_unbound_wq, &accept_work);
}

static struct socket *new_listener(struct net *net, bool ipv6)
{
	struct socket *sock;
	struct sock *sk;
	int error;

	error = sock_create_kern(net, ipv6 ? PF_INET6 : PF_INET, SOCK_STREAM, IPPROTO_TCP, &sock);
	if (error)
		return ERR_PTR(error);
	sk = sock->sk;
	if (ipv6)
		ip6_sock_set_v6only(sk);
	lock_sock(sk);
	/* Its connections are at any address, whoever has that. */
	inet_set_bit(TRANSPARENT, sk);
	write_lock_bh(&sk->sk_callback_lock);
	sk->sk_data_ready = end_came;
	write_unlock_bh(&sk->sk_callback_lock);
	release_sock(sk);
	/* It takes some port, which no packet names: they are given to it (arrives()). */
	error = kernel_listen(sock, WAITING_MOST);
	if (error) {
		sock_release(sock);
		return ERR_PTR(error);
	}
	return sock;
}

static struct net_device *new_way(struct net *net)
{
	struct net_device *device = alloc_netdev(0, "way", NET_NAME_PREDICTABLE, set_up_way);
	int error;

	if (!device)
		return ERR_PTR(-ENOMEM);
	dev_net_set(device, net);
	rtnl_lock();
	error = register_netdevice(device);
	if (error) {
		rtnl_unlock();
		free_netdev(device);
		return ERR_PTR(error);
	}
	error = dev_open(device, NULL) ?: lead_everywhere(net, device);
	if (error)
		unregister_netdevice(device);
	rtnl_unlock();
	if (error) {
		free_netdev(device);
		return ERR_PTR(error);
	}
	return device;
}

static int make_ends(void)
{
	struct net *net = copy_net_ns(CLONE_NEWNET, &init_user_ns, &init_net);
	int i, error;

	if (IS_ERR(net))
		return PTR_ERR(net);
	/*
	 * A first packet comes here only once the host has a connection for it, so there is nobody to
	 * be careful of. And nobody tells an end of a shorter way to the container: it finds out.
	 */
	WRITE_ONCE(net->ipv4.sysctl_tcp_syncookies, 0);
	WRITE_ONCE(net->ipv4.sysctl_max_syn_backlog, 4 * WAITING_MOST);
	WRITE_ONCE(net->ipv4.sysctl_tcp_mtu_probing, 1);
	way = new_way(net);
	if (IS_ERR(way)) {
		error = PTR_ERR(way);
		goto put;
	}
	for (i = 0; i < ARRAY_SIZE(arrived); i++) {
		arrived[i] = new_arrived(net, way, i);
		listeners[i] = arrived[i] ? new_listener(net, i) : ERR_PTR(-ENOMEM);
		if (IS_ERR(listeners[i])) {
			error = PTR_ERR(listeners[i]);
			goto undo;
		}
	}
	ends_net = net;
	return 0;
undo:
	for (; i >= 0; i--) {
		if (!IS_ERR(listeners[i]))
			sock_release(listeners[i]);
		listeners[i] = NULL;
		dst_release(arrived[i]);
		arrived[i] = NULL;
	}
	unregister_netdev(way);
	free_netdev(way);
put:
	way = NULL;
	put_net(net);
	return error;
}

int hosted_tcp_ready(void)
{
	int error = 0;

	if (smp_load_acquire(&ready))
		return 0;
	mutex_lock(&ready_lock);
	if (!ready) {
		error = make_ends();
		if (!error)
			smp_store_release(&ready, true);
	}
	mutex_unlock(&ready_lock);
	return error;
}

/* The guest's end that the packet is for: a socket, one that comes to be, or what is left of one. */
static struct sock *end_of(const struct hosted_ends *ends)
{
	if (!smp_load_acquire(&ready))
		return NULL;
	if (ends->ipv6)
		return __inet6_lookup_established(ends_net, &ends->here, ends->here_port,
						  &ends->there, ntohs(ends->there_port),
						  way->ifindex, 0);
	return __inet_lookup_established(ends_net, ends->here.s6_addr32[0], ends->here_port,
					 ends->there.s6_addr32[0], ntohs(ends->there_port),
					 way->ifindex, 0);
}

/*
 * The packet comes to the end `sk`, which this lets go of: to TCP as from the device, which finds the
 * socket with the packet. Under rcu_read_lock().
 */
static void arrives(struct sk_buff *skb, struct sock *sk, bool ipv6)
{
	skb_orphan(skb);
	skb_scrub_packet(skb, true);
	skb->dev = way;
	skb->skb_iif = way->ifindex;
	skb_dst_set_noref(skb, arrived[ipv6]);
	skb->sk = sk;
	skb->destructor = sock_edemux;
	if (ipv6) {
		memset(IP6CB(skb), 0, sizeof(*IP6CB(skb)));
		IP6CB(skb)->iif = skb->skb_iif;
		IP6CB(skb)->nhoff = offsetof(struct ipv6hdr, nexthdr);
		skb_set_transport_header(skb, sizeof(struct ipv6hdr));
		ip6_input(skb);
	} else {
		memset(IPCB(skb), 0, sizeof(*IPCB(skb)));
		IPCB(skb)->iif = skb->skb_iif;
		ip_local_deliver(skb);
	}
}

/* A first packet comes to who takes connections. */
static void arrives_first(struct hosted_flow *flow, struct sk_buff *skb)
{
	bool ipv6 = flow->key.ipv6;
	struct sock *sk = listeners[ipv6]->sk;

	flow->first_packets++;
	flow->handed = ktime_get_ns();
	sock_hold(sk);
	arrives(skb, sk, ipv6);
}

/* Says to the sender of the packet that there is no such connection. */
static void send_reset(const struct sk_buff *skb, const struct hosted_ends *ends)
{
	const struct tcphdr *of = tcp_hdr(skb);
	struct sk_buff *answer;
	struct tcphdr *tcp;

	if (of->rst)
		return;
	answer = hosted_forward_answer(ends, NULL, IPPROTO_TCP, 64, sizeof(*tcp));
	if (!answer)
		return;
	tcp = tcp_hdr(answer);
	memset(tcp, 0, sizeof(*tcp));
	tcp->source = ends->there_port;
	tcp->dest = ends->here_port;
	tcp->doff = sizeof(*tcp) / 4;
	tcp->rst = 1;
	if (of->ack) {
		tcp->seq = of->ack_seq;
	} else {
		tcp->ack = 1;
		tcp->ack_seq = htonl(ntohl(of->seq) + of->syn + of->fin + skb->len -
				     skb_transport_offset(skb) - of->doff * 4);
	}
	hosted_forward_sum(answer, ends->ipv6, IPPROTO_TCP, offsetof(struct tcphdr, check));
	hosted_forward_enters(answer, ends->ipv6, false);
}

void hosted_tcp_leaves(struct sk_buff *skb, const struct hosted_ends *ends)
{
	const struct tcphdr *tcp = tcp_hdr(skb);
	bool first = tcp->syn && !tcp->ack && !tcp->rst;
	struct sock *sk = end_of(ends);
	struct hosted_flow *flow;

	if (sk && first && sk->sk_state == TCP_TIME_WAIT) {
		/* The same ports again, for a new connection, which needs one of the host's first. */
		inet_twsk_deschedule_put(inet_twsk(sk));
		sk = NULL;
	}
	if (sk) {
		arrives(skb, sk, ends->ipv6);
		return;
	}
	if (first) {
		flow = hosted_flow_begin(ends, &skb);
		if (!skb)
			return;
		/* It comes again until it is answered, also where the first one was lost. */
		if (flow && READ_ONCE(flow->open) && !READ_ONCE(flow->sock)) {
			arrives_first(flow, skb);
			return;
		}
	} else {
		flow = hosted_flow_find(ends);
		if (!flow)
			send_reset(skb, ends);
		else if (tcp->rst && !READ_ONCE(flow->sock))
			hosted_flow_end(flow);
	}
	kfree_skb(skb);
}

/* The first packet, which waits. */
static struct sk_buff *take_first(struct hosted_flow *flow)
{
	struct sk_buff *skb;

	spin_lock_bh(&flow->lock);
	skb = __skb_dequeue(&flow->held);
	spin_unlock_bh(&flow->lock);
	return skb;
}

void hosted_tcp_refused(struct hosted_flow *flow, int error)
{
	struct sk_buff *skb = take_first(flow);

	flow->error = error;
	if (!skb)
		return;
	if (error == ECONNREFUSED || error == ECONNRESET)
		send_reset(skb, &flow->key);
	else
		hosted_forward_refuse(&flow->key, error, skb_transport_header(skb));
	kfree_skb(skb);
}

/* The host's connection is there, or there is none. */
static void begin(struct hosted_flow *flow, unsigned long state)
{
	struct sk_buff *skb;

	if (state & HOSTED_LINK_MADE) {
		set_link(flow->link);
		flow->made = ktime_get_ns();
		WRITE_ONCE(flow->open, true);
		flow->used = jiffies;
		mod_timer(&flow->idle, jiffies + THERE_WITHIN);
		skb = take_first(flow);
		guard(rcu)();
		if (skb)
			arrives_first(flow, skb);
		return;
	}
	if (state & (HOSTED_LINK_ENDED | HOSTED_LINK_BROKEN)) {
		hosted_tcp_refused(flow, hosted_host->link_error(flow->link));
		hosted_flow_end(flow);
	}
}

void hosted_tcp_news(struct hosted_flow *flow)
{
	struct socket *sock;
	struct sock *sk;

	if (!flow->open) {
		begin(flow, hosted_host->link_state(flow->link));
		return;
	}
	spin_lock_bh(&flow->lock);
	sock = flow->sock;
	spin_unlock_bh(&flow->lock);
	if (!sock) {
		/* The container never took the answer, or it ended before anybody had it here. */
		if (time_after_eq(jiffies, flow->used + THERE_WITHIN)) {
			flow->reset = true;
			hosted_flow_end(flow);
		}
		return;
	}
	/* It stays while this looks: whoever lets go of it waits for this first. */
	sk = sock->sk;
	bh_lock_sock(sk);
	/* Only who takes it or lets go of it has it otherwise, and the first has it looked at then. */
	if (!sock_owned_by_user(sk))
		look_at_end(flow, sk);
	bh_unlock_sock(sk);
}

/* The address in `ends` of one side with its port, as sockets have it. How long that is. */
static int address_for(struct sockaddr_storage *at, const struct in6_addr *address, __be16 port,
		       bool ipv6)
{
	struct sockaddr_in6 *v6 = (struct sockaddr_in6 *)at;
	struct sockaddr_in *v4 = (struct sockaddr_in *)at;

	memset(at, 0, sizeof(*at));
	if (ipv6) {
		v6->sin6_family = AF_INET6;
		v6->sin6_addr = *address;
		v6->sin6_port = port;
		return sizeof(*v6);
	}
	v4->sin_family = AF_INET;
	v4->sin_addr.s_addr = address->s6_addr32[0];
	v4->sin_port = port;
	return sizeof(*v4);
}

/* A socket that has the other side's address, to connect to the guest's with. */
static struct socket *new_end(const struct hosted_ends *ends, bool itself)
{
	struct sockaddr_storage at;
	struct socket *sock;
	struct sock *sk;
	int length, error;

	error = sock_create_kern(ends_net, ends->ipv6 ? PF_INET6 : PF_INET, SOCK_STREAM,
				 IPPROTO_TCP, &sock);
	if (error)
		return ERR_PTR(error);
	sk = sock->sk;
	lock_sock(sk);
	inet_set_bit(TRANSPARENT, sk);
	/* One address and port may have a connection to each of several of the guest's. */
	sk->sk_reuse = SK_CAN_REUSE;
	WRITE_ONCE(sk->sk_mark, itself ? ITSELF : 0);
	release_sock(sk);
	length = address_for(&at, &ends->there, ends->there_port, ends->ipv6);
	error = kernel_bind(sock, (struct sockaddr *)&at, length);
	if (error) {
		sock_release(sock);
		return ERR_PTR(error);
	}
	return sock;
}

bool hosted_tcp_takes(struct sock *listener, unsigned long link, const struct hosted_address *from)
{
	bool itself = hosted_is_loopback(from), comes;
	struct sockaddr_storage at;
	struct hosted_ends ends;
	struct hosted_flow *flow;
	struct socket *sock;
	int length, error;

	rcu_read_lock();
	comes = hosted_forward_comes(listener, from, IPPROTO_TCP, &ends);
	rcu_read_unlock();
	if (!comes || !hosted_forward_leads(&ends, itself) || hosted_tcp_ready())
		return false;
	sock = new_end(&ends, itself);
	if (IS_ERR(sock))
		return false;
	flow = hosted_flow_take(&ends, link);
	if (!flow) {
		sock_release(sock);
		return false;
	}
	set_link(link);
	/* Nobody has the flow yet who could end it. */
	give_end(flow, sock);
	length = address_for(&at, &ends.here, ends.here_port, ends.ipv6);
	error = kernel_connect(sock, (struct sockaddr *)&at, length, O_NONBLOCK);
	if ((error && error != -EINPROGRESS) || hosted_flow_follow(flow)) {
		flow->reset = true;
		hosted_flow_end(flow);
	}
	hosted_flow_put(flow);
	return true;
}

void hosted_tcp_let_go(struct hosted_flow *flow)
{
	struct socket *sock;

	spin_lock_bh(&flow->lock);
	sock = flow->sock;
	flow->sock = NULL;
	spin_unlock_bh(&flow->lock);
	if (sock) {
		lock_sock(sock->sk);
		WRITE_ONCE(sock->sk->sk_user_data, NULL);
		release_sock(sock->sk);
		if (flow->reset)
			sock_no_linger(sock->sk);
		sock_release(sock);
	}
	if (flow->reset && flow->link)
		hosted_host->link_set(flow->link, HOSTED_SOCKET_RESET, 1);
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Datagrams to many at once: to the members of a group, or to everybody on a network.
 *
 * Programs find other devices by them. A group is joined on one network, and the networks are the
 * host's, so it is the host's socket that joins. A group on a device of the guest's own, such as
 * the loopback, is the kernel's as ever.
 */

#include <linux/igmp.h>
#include <linux/in6.h>
#include <linux/ipv6.h>
#include <linux/slab.h>
#include <net/inet_sock.h>
#include <net/ipv6.h>
#include <net/net_namespace.h>
#include <net/sock.h>

#include <asm/host.h>

#include "groups.h"
#include "link.h"
#include "network.h"

struct hosted_group {
	struct hosted_group *next;
	struct hosted_address at;	/* its scope is the host's network */
};

/* What a program names a group by: where `number` is 0, by the address `on` if that is not 0. */
struct named {
	struct hosted_address group;
	__be32 on;
	int number;
	bool join;
};

/*
 * Which of the host's networks is meant. -ENOIOCTLCMD when it is a device of the guest's, and
 * -ENODEV when there is none such.
 */
static long network_of(int number, __be32 on)
{
	unsigned int index = hosted_network_index(number);

	if (number)
		return !index ? -ENOIOCTLCMD : hosted_network_is(index) ? index : -ENODEV;
	if (ipv4_is_loopback(on))
		return -ENOIOCTLCMD;
	return hosted_network_at(on) ?: -ENODEV;
}

static bool take_v4(struct named *it, __be32 address)
{
	memcpy(it->group.bytes, &address, sizeof(address));
	return ipv4_is_multicast(address);
}

static bool take_v6(struct named *it, const struct in6_addr *address)
{
	it->group.ipv6 = 1;
	memcpy(it->group.bytes, address, sizeof(*address));
	return ipv6_addr_is_multicast(address);
}

static int read_v4(struct named *it, sockptr_t value, unsigned int length)
{
	struct ip_mreqn says = {};

	if (length < sizeof(struct ip_mreq))
		return -EINVAL;
	if (copy_from_sockptr(&says, value, length < sizeof(says) ? sizeof(struct ip_mreq) :
								    sizeof(says)))
		return -EFAULT;
	it->number = says.imr_ifindex;
	it->on = says.imr_address.s_addr;
	return take_v4(it, says.imr_multiaddr.s_addr) ? 0 : -EINVAL;
}

static int read_v6(struct named *it, sockptr_t value, unsigned int length)
{
	struct ipv6_mreq says;

	if (length < sizeof(says))
		return -EINVAL;
	if (copy_from_sockptr(&says, value, sizeof(says)))
		return -EFAULT;
	it->number = says.ipv6mr_ifindex;
	return take_v6(it, &says.ipv6mr_multiaddr) ? 0 : -EINVAL;
}

static int read_either(struct named *it, int level, sockptr_t value, unsigned int length)
{
	struct group_req says;
	bool good;

	if (length < sizeof(says))
		return -EINVAL;
	if (copy_from_sockptr(&says, value, sizeof(says)))
		return -EFAULT;
	it->number = says.gr_interface;
	if (level == SOL_IP)
		good = says.gr_group.ss_family == AF_INET &&
		       take_v4(it, ((struct sockaddr_in *)&says.gr_group)->sin_addr.s_addr);
	else
		good = says.gr_group.ss_family == AF_INET6 &&
		       take_v6(it, &((struct sockaddr_in6 *)&says.gr_group)->sin6_addr);
	return good ? 0 : -EINVAL;
}

/* Socket locked, but not all the time (hosted_socket_get): another thread may join meanwhile. */
static int join(struct sock *sk, struct hosted_groups *groups, unsigned long link,
		const struct hosted_address *at)
{
	struct hosted_group *it, **end;
	int count, error;

again:
	count = 0;
	for (end = &groups->first; *end; end = &(*end)->next, count++)
		if (!memcmp(&(*end)->at, at, sizeof(*at)))
			return -EADDRINUSE;
	if (count >= READ_ONCE(init_net.ipv4.sysctl_igmp_max_memberships))
		return -ENOBUFS;
	it = sock_kmalloc(sk, sizeof(*it), GFP_KERNEL);
	if (!it)
		return -ENOMEM;
	it->next = NULL;
	it->at = *at;
	error = link ? hosted_host->datagram_group(current->thread.guest, link, at, 1) : 0;
	if (!error) {
		*end = it;
		return 0;
	}
	sock_kfree_s(sk, it, sizeof(*it));
	if (!hosted_socket_wanted(error))
		return error;
	error = hosted_socket_get(sk, error);
	if (error)
		return error;
	goto again;
}

static int leave(struct sock *sk, struct hosted_groups *groups, unsigned long link,
		 const struct hosted_address *at)
{
	struct hosted_group *it, **from;

	for (from = &groups->first; *from; from = &(*from)->next) {
		if (memcmp(&(*from)->at, at, sizeof(*at)))
			continue;
		it = *from;
		*from = it->next;
		/* A network that went took its members with it. */
		if (link)
			hosted_host->datagram_group(current->thread.guest, link, at, 0);
		sock_kfree_s(sk, it, sizeof(*it));
		return 0;
	}
	return -EADDRNOTAVAIL;
}

/* Which network datagrams to groups go out on. The kernel would look for a device for it. */
static int send_on_v4(struct sock *sk, sockptr_t value, unsigned int length)
{
	struct ip_mreqn says = {};
	long index;

	if (length < sizeof(struct in_addr))
		return -EINVAL;
	if (length < sizeof(struct ip_mreq)) {
		if (copy_from_sockptr(&says.imr_address, value, sizeof(says.imr_address)))
			return -EFAULT;
	} else if (copy_from_sockptr(&says, value, length < sizeof(says) ? sizeof(struct ip_mreq) :
									   sizeof(says))) {
		return -EFAULT;
	}
	if (!says.imr_ifindex && !says.imr_address.s_addr)
		return -ENOIOCTLCMD;
	index = network_of(says.imr_ifindex, says.imr_address.s_addr);
	if (index < 0)
		return index == -ENODEV ? -EADDRNOTAVAIL : index;
	WRITE_ONCE(inet_sk(sk)->mc_index, hosted_network_number(index));
	WRITE_ONCE(inet_sk(sk)->mc_addr, says.imr_address.s_addr);
	return 0;
}

static int send_on_v6(struct sock *sk, sockptr_t value, unsigned int length)
{
	long index;
	int number;

	if (length < sizeof(number))
		return -EINVAL;
	if (copy_from_sockptr(&number, value, sizeof(number)))
		return -EFAULT;
	if (!number)
		return -ENOIOCTLCMD;
	index = network_of(number, 0);
	if (index < 0)
		return index;
	WRITE_ONCE(inet6_sk(sk)->mcast_oif, number);
	return 0;
}

int hosted_groups_set(struct sock *sk, struct hosted_groups *groups, unsigned long link, int level,
		      int name, sockptr_t value, unsigned int length)
{
	struct named it = {};
	long index;
	int error;

	if (!net_eq(sock_net(sk), &init_net) ||
	    (level != SOL_IP && (level != SOL_IPV6 || sk->sk_family != PF_INET6)))
		return -ENOIOCTLCMD;
	if (name == MCAST_JOIN_GROUP || name == MCAST_LEAVE_GROUP) {
		it.join = name == MCAST_JOIN_GROUP;
		error = read_either(&it, level, value, length);
	} else if (level == SOL_IP && (name == IP_ADD_MEMBERSHIP || name == IP_DROP_MEMBERSHIP)) {
		it.join = name == IP_ADD_MEMBERSHIP;
		error = read_v4(&it, value, length);
	} else if (level == SOL_IPV6 &&
		   (name == IPV6_ADD_MEMBERSHIP || name == IPV6_DROP_MEMBERSHIP)) {
		it.join = name == IPV6_ADD_MEMBERSHIP;
		error = read_v6(&it, value, length);
	} else if (level == SOL_IP && name == IP_MULTICAST_IF) {
		return send_on_v4(sk, value, length);
	} else if (level == SOL_IPV6 && name == IPV6_MULTICAST_IF) {
		return send_on_v6(sk, value, length);
	} else {
		return -ENOIOCTLCMD;
	}
	if (error)
		return error;
	index = network_of(it.number, it.on);
	if (index < 0)
		return index;
	it.group.scope = index;
	return it.join ? join(sk, groups, link, &it.group) : leave(sk, groups, link, &it.group);
}

void hosted_groups_join(struct sock *sk, struct hosted_groups *groups, unsigned long link)
{
	unsigned long thread = current->thread.guest;
	struct hosted_group *it;
	int error;

again:
	/* One whose network went since is like one on a device that went. */
	for (it = groups->first; it; it = it->next) {
		error = hosted_host->datagram_group(thread, link, &it->at, 1);
		if (!hosted_socket_wanted(error))
			continue;
		if (hosted_socket_try(sk, error, &thread))
			return;
		/* The groups may be others by now. It is a member of those before already. */
		goto again;
	}
}

/* How datagrams to groups go, in the host's words. */
static unsigned long says(int number, int hops, bool here)
{
	unsigned int index = number ? hosted_network_index(number) : hosted_network_at(0);

	return index | (unsigned long)(u8)hops << HOSTED_GROUPS_HOPS |
	       (here ? HOSTED_GROUPS_HERE : 0);
}

static void pass(unsigned long link, unsigned long which, unsigned long *said, unsigned long now)
{
	if (*said == now)
		return;
	*said = now;
	hosted_host->link_set(link, which, now);
}

void hosted_groups_pass(struct sock *sk, struct hosted_groups *groups, unsigned long link)
{
	int bound = READ_ONCE(sk->sk_bound_dev_if);
	bool broadcast = sock_flag(sk, SOCK_BROADCAST);
	struct inet_sock *inet = inet_sk(sk);
	struct ipv6_pinfo *np;

	if (broadcast != groups->broadcast) {
		groups->broadcast = broadcast;
		hosted_host->link_set(link, HOSTED_SOCKET_BROADCAST, broadcast);
	}
	pass(link, HOSTED_SOCKET_GROUPS4, &groups->said4,
	     says(READ_ONCE(inet->mc_index) ?: bound, READ_ONCE(inet->mc_ttl),
		  inet_test_bit(MC_LOOP, sk)));
	if (sk->sk_family != PF_INET6)
		return;
	np = inet6_sk(sk);
	pass(link, HOSTED_SOCKET_GROUPS6, &groups->said6,
	     says(READ_ONCE(np->mcast_oif) ?: bound, READ_ONCE(np->mcast_hops),
		  inet6_test_bit(MC6_LOOP, sk)));
}

void hosted_groups_forget(struct sock *sk, struct hosted_groups *groups)
{
	struct hosted_group *it;

	while ((it = groups->first)) {
		groups->first = it->next;
		sock_kfree_s(sk, it, sizeof(*it));
	}
}

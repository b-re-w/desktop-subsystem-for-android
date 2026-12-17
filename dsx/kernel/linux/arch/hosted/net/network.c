// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's networks, as programs of the guest see them.
 *
 * The guest has no network device: what its programs send goes through sockets of the host's. A
 * program that asks which addresses this computer has, and what their networks are called, is
 * told the host's. Only the answers are here, and there is nothing in them that a packet could be
 * sent to.
 *
 * The host interrupts when they change. The list is taken over then, and programs that listen for
 * changes hear of what came and what went, as from a device.
 */

#include <linux/if.h>
#include <linux/if_addr.h>
#include <linux/inetdevice.h>
#include <linux/init.h>
#include <linux/netdevice.h>
#include <linux/rcupdate.h>
#include <linux/rtnetlink.h>
#include <linux/slab.h>
#include <linux/sockios.h>
#include <linux/uaccess.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>
#include <net/addrconf.h>
#include <net/inet_sock.h>
#include <net/ipv6.h>
#include <net/netlink.h>
#include <net/rtnetlink.h>
#include <net/sock.h>

#include <asm/host.h>

#include "network.h"

/*
 * The kernel asks every family it knows for its addresses when a program wants all, and these are
 * of one that has none itself. Its number is after those of IPv4 and IPv6, and so are they.
 */
#define ANSWERS_AS	AF_ASH

/* Room for so many addresses is made at first. */
#define USUALLY		16

struct networks {
	struct rcu_head rcu;
	unsigned int sequence;	/* another one for each list, and never 0 */
	unsigned int count;
	struct hosted_network each[] __counted_by(count);
};

static struct networks __rcu *networks;

/*
 * A device for each network by its index there, for the rules about packets (packet.c). The
 * kernel has none of them in its list. They stay when the network is gone: a packet may still
 * name it, and it mostly comes back.
 */
static DEFINE_XARRAY(devices);

static __be32 v4_of(const struct hosted_network *it)
{
	__be32 address;

	memcpy(&address, it->bytes, sizeof(address));
	return address;
}

static int put_attributes(struct sk_buff *skb, const struct hosted_network *it, u32 flags)
{
	/* Nobody is told for how long: the host takes care of it, and says when it is over. */
	struct ifa_cacheinfo times = {
		.ifa_prefered = flags & IFA_F_DEPRECATED ? 0 : INFINITY_LIFE_TIME,
		.ifa_valid = INFINITY_LIFE_TIME,
	};
	__be32 v4 = v4_of(it);

	if (it->ipv6) {
		if (nla_put(skb, IFA_ADDRESS, sizeof(it->bytes), it->bytes))
			return -EMSGSIZE;
	} else if (nla_put_in_addr(skb, IFA_ADDRESS, v4) ||
		   nla_put_in_addr(skb, IFA_LOCAL, v4) ||
		   (it->prefix < 31 &&
		    nla_put_in_addr(skb, IFA_BROADCAST, v4 | ~inet_make_mask(it->prefix))) ||
		   nla_put_string(skb, IFA_LABEL, it->name)) {
		return -EMSGSIZE;
	}
	if (nla_put_u32(skb, IFA_FLAGS, flags) ||
	    nla_put(skb, IFA_CACHEINFO, sizeof(times), &times))
		return -EMSGSIZE;
	return 0;
}

static bool is_link_local(const struct hosted_network *it)
{
	if (it->ipv6)
		return ipv6_addr_type((const struct in6_addr *)it->bytes) & IPV6_ADDR_LINKLOCAL;
	return ipv4_is_linklocal_169(v4_of(it));
}

/* One address in the words of rtnetlink. `cb` is of the question it is part of the answer to. */
static int put_network(struct sk_buff *skb, const struct hosted_network *it, int event, u32 portid,
		       u32 seq, struct netlink_callback *cb)
{
	u32 flags = IFA_F_PERMANENT;
	struct ifaddrmsg *says;
	struct nlmsghdr *header;

	if (it->flags & HOSTED_NETWORK_TEMPORARY)
		flags |= IFA_F_TEMPORARY;
	if (it->flags & HOSTED_NETWORK_DEPRECATED)
		flags |= IFA_F_DEPRECATED;
	header = nlmsg_put(skb, portid, seq, event, sizeof(*says), cb ? NLM_F_MULTI : 0);
	if (!header)
		return -EMSGSIZE;
	says = nlmsg_data(header);
	says->ifa_family = it->ipv6 ? AF_INET6 : AF_INET;
	says->ifa_prefixlen = it->prefix;
	says->ifa_flags = (u8)flags;
	says->ifa_scope = is_link_local(it) ? RT_SCOPE_LINK : RT_SCOPE_UNIVERSE;
	says->ifa_index = hosted_network_number(it->index);
	if (put_attributes(skb, it, flags)) {
		nlmsg_cancel(skb, header);
		return -EMSGSIZE;
	}
	if (cb)
		nl_dump_check_consistent(cb, header);
	nlmsg_end(skb, header);
	return 0;
}

/* Part of the answer to who wants all addresses (RTM_GETADDR). */
static int dump(struct sk_buff *skb, struct netlink_callback *cb)
{
	struct ifaddrmsg *asks = nlmsg_payload(cb->nlh, sizeof(*asks));
	unsigned int wanted = cb->strict_check && asks ? asks->ifa_index : 0;
	const struct networks *list;
	unsigned long at;
	int error = 0;

	if (!net_eq(sock_net(skb->sk), &init_net))
		return 0;
	rcu_read_lock();
	list = rcu_dereference(networks);
	if (list) {
		cb->seq = list->sequence;
		for (at = cb->args[0]; at < list->count; at++) {
			if (wanted && wanted != hosted_network_number(list->each[at].index))
				continue;
			error = put_network(skb, &list->each[at], RTM_NEWADDR,
					    NETLINK_CB(cb->skb).portid, cb->nlh->nlmsg_seq, cb);
			if (error)
				break;
		}
		cb->args[0] = at;
	}
	rcu_read_unlock();
	return error;
}

static const struct rtnl_msg_handler answers[] __initconst = {
	{ .protocol = ANSWERS_AS, .msgtype = RTM_GETADDR, .dumpit = dump },
};

static void tell(const struct hosted_network *it, int event)
{
	u32 group = it->ipv6 ? RTNLGRP_IPV6_IFADDR : RTNLGRP_IPV4_IFADDR;
	struct sk_buff *skb = nlmsg_new(NLMSG_DEFAULT_SIZE, GFP_KERNEL);
	int error = skb ? put_network(skb, it, event, 0, 0, NULL) : -ENOBUFS;

	if (error) {
		kfree_skb(skb);
		rtnl_set_sk_err(&init_net, group, error);
		return;
	}
	rtnl_notify(skb, &init_net, 0, group, NULL, GFP_KERNEL);
}

static const struct hosted_network *find(const struct networks *list,
					 const struct hosted_network *like)
{
	unsigned int i;

	for (i = 0; list && i < list->count; i++)
		if (list->each[i].index == like->index && list->each[i].ipv6 == like->ipv6 &&
		    !memcmp(list->each[i].bytes, like->bytes, sizeof(like->bytes)))
			return &list->each[i];
	return NULL;
}

static struct networks *ask_host(void)
{
	unsigned long room = USUALLY, count;
	struct networks *list;

	for (;;) {
		list = kzalloc(struct_size(list, each, room), GFP_KERNEL);
		if (!list)
			return NULL;
		list->count = room;
		count = hosted_host->networks(list->each, room);
		if (count <= room) {
			list->count = count;
			return list;
		}
		kfree(list);
		room = count;
	}
}

static void have_device(const struct hosted_network *it)
{
	struct net_device *device = xa_load(&devices, it->index);

	if (device) {
		if (strcmp(device->name, it->name))
			strscpy(device->name, it->name);
		return;
	}
	device = alloc_netdev_dummy(0);
	if (!device)
		return;
	device->ifindex = hosted_network_number(it->index);
	strscpy(device->name, it->name);
	if (xa_err(xa_store(&devices, it->index, device, GFP_KERNEL)))
		free_netdev(device);
}

/* Takes the host's list over. One at a time: only the work below does it. */
static void look(struct work_struct *work)
{
	struct networks *now = ask_host(), *before;
	const struct hosted_network *known;
	unsigned int i;

	if (!now)
		return;
	before = rcu_dereference_protected(networks, true);
	now->sequence = before ? before->sequence + 1 : 1;
	if (!now->sequence)
		now->sequence = 1;
	for (i = 0; i < now->count; i++)
		have_device(&now->each[i]);
	rcu_assign_pointer(networks, now);
	for (i = 0; before && i < before->count; i++)
		if (!find(now, &before->each[i]))
			tell(&before->each[i], RTM_DELADDR);
	for (i = 0; i < now->count; i++) {
		known = find(before, &now->each[i]);
		if (!known || memcmp(known, &now->each[i], sizeof(*known)))
			tell(&now->each[i], RTM_NEWADDR);
	}
	if (before)
		kfree_rcu(before, rcu);
}

static DECLARE_WORK(look_work, look);

void hosted_network_interrupt(void)
{
	schedule_work(&look_work);
}

/* One of the host's networks by its name, or by its number with NULL. Under rcu_read_lock(). */
static const struct hosted_network *network(const char *name, int number, bool v4)
{
	const struct networks *list = rcu_dereference(networks);
	unsigned int i;

	for (i = 0; list && i < list->count; i++) {
		const struct hosted_network *it = &list->each[i];

		if (v4 && it->ipv6)
			continue;
		if (name ? !strcmp(name, it->name) : number == hosted_network_number(it->index))
			return it;
	}
	return NULL;
}

static int answer(unsigned int cmd, struct ifreq *asks, const struct hosted_network *it)
{
	struct sockaddr_in *address = (struct sockaddr_in *)&asks->ifr_addr;
	__be32 mask = inet_make_mask(it->prefix);

	switch (cmd) {
	case SIOCGIFNAME:
		strscpy(asks->ifr_name, it->name);
		return 0;
	case SIOCGIFINDEX:
		asks->ifr_ifindex = hosted_network_number(it->index);
		return 0;
	case SIOCGIFFLAGS:
		asks->ifr_flags = IFF_UP | IFF_RUNNING | IFF_BROADCAST | IFF_MULTICAST;
		return 0;
	case SIOCGIFMTU:
		asks->ifr_mtu = min_t(u32, it->mtu, INT_MAX);
		return 0;
	}
	memset(address, 0, sizeof(*address));
	address->sin_family = AF_INET;
	if (cmd == SIOCGIFNETMASK)
		address->sin_addr.s_addr = mask;
	else if (cmd == SIOCGIFADDR)
		address->sin_addr.s_addr = v4_of(it);
	else if (it->prefix < 31)
		address->sin_addr.s_addr = v4_of(it) | ~mask;
	return 0;
}

int hosted_network_ioctl(struct socket *sock, unsigned int cmd, unsigned long arg)
{
	struct ifreq __user *user = (struct ifreq __user *)arg;
	const struct hosted_network *it;
	bool v4 = false;
	struct ifreq asks;
	int error;

	switch (cmd) {
	case SIOCGIFADDR:
	case SIOCGIFBRDADDR:
	case SIOCGIFNETMASK:
		if (sock->ops->family != PF_INET)
			return -ENOIOCTLCMD;
		v4 = true;
		break;
	case SIOCGIFNAME:
	case SIOCGIFINDEX:
	case SIOCGIFFLAGS:
	case SIOCGIFMTU:
		break;
	default:
		return -ENOIOCTLCMD;
	}
	if (!net_eq(sock_net(sock->sk), &init_net))
		return -ENOIOCTLCMD;
	if (copy_from_user(&asks, user, sizeof(asks)))
		return -EFAULT;
	asks.ifr_name[IFNAMSIZ - 1] = 0;
	rcu_read_lock();
	it = network(cmd == SIOCGIFNAME ? NULL : asks.ifr_name, asks.ifr_ifindex, v4);
	error = it ? answer(cmd, &asks, it) : -ENOIOCTLCMD;
	rcu_read_unlock();
	if (!error && copy_to_user(user, &asks, sizeof(asks)))
		return -EFAULT;
	return error;
}

/*
 * All IPv4 addresses (SIOCGIFCONF): the host's come after the kernel's own. With no room given the
 * answer is how much they need, and with too little those that fit.
 */
int __wrap_dev_ifconf(struct net *net, struct ifconf __user *user)
{
	int error, length, room, i = 0, put = 0;
	const struct networks *list;
	struct ifconf asks;
	struct ifreq says;

	if (copy_from_user(&asks, user, sizeof(asks)))
		return -EFAULT;
	error = __real_dev_ifconf(net, user);
	if (error || !net_eq(net, &init_net) || in_compat_syscall())
		return error;
	if (get_user(length, &user->ifc_len))
		return -EFAULT;
	room = asks.ifc_len - length;
	for (;; i++) {
		memset(&says, 0, sizeof(says));
		rcu_read_lock();
		list = rcu_dereference(networks);
		while (list && i < list->count && list->each[i].ipv6)
			i++;
		if (!list || i >= list->count) {
			rcu_read_unlock();
			break;
		}
		strscpy(says.ifr_name, list->each[i].name);
		answer(SIOCGIFADDR, &says, &list->each[i]);
		rcu_read_unlock();
		if (asks.ifc_buf) {
			if (room - put < (int)sizeof(says))
				break;
			if (copy_to_user(asks.ifc_buf + length + put, &says, sizeof(says)))
				return -EFAULT;
		}
		put += sizeof(says);
	}
	return put_user(length + put, &user->ifc_len);
}

/* The address, on the host's network `index` unless that is 0. Under rcu_read_lock(). */
static const struct hosted_network *with_address(const struct networks *list, const void *bytes,
						 bool ipv6, unsigned int index)
{
	unsigned int i;

	for (i = 0; list && i < list->count; i++)
		if (list->each[i].ipv6 == ipv6 && (!index || list->each[i].index == index) &&
		    !memcmp(list->each[i].bytes, bytes, ipv6 ? 16 : 4))
			return &list->each[i];
	return NULL;
}

/* Whether the host has the address, on its network `index` unless that is 0. */
static bool is_hosts(const void *bytes, bool ipv6, unsigned int index)
{
	guard(rcu)();
	return with_address(rcu_dereference(networks), bytes, ipv6, index);
}

struct net_device *hosted_network_device(const void *bytes, bool ipv6)
{
	const struct networks *list;
	const struct hosted_network *it;

	guard(rcu)();
	list = rcu_dereference(networks);
	it = with_address(list, bytes, ipv6, 0);
	/* The host has the one it would rather use first. */
	if (!it && list && list->count)
		it = &list->each[0];
	return it ? xa_load(&devices, it->index) : NULL;
}

unsigned int hosted_network_at(__be32 address)
{
	const struct networks *list;
	unsigned int found = 0, i;

	rcu_read_lock();
	list = rcu_dereference(networks);
	for (i = 0; list && i < list->count && !found; i++)
		if (!address || (!list->each[i].ipv6 && v4_of(&list->each[i]) == address))
			found = list->each[i].index;
	rcu_read_unlock();
	return found;
}

bool hosted_network_is(unsigned int index)
{
	bool found;

	rcu_read_lock();
	found = index && network(NULL, hosted_network_number(index), false);
	rcu_read_unlock();
	return found;
}

/*
 * The kernel lets a socket have an address that is on no device when the program says so
 * (IP_FREEBIND). Here the kernel says it, for this one call.
 */
static int bind_freely(struct socket *sock, const struct proto_ops *ops, struct sockaddr *uaddr,
		       int length)
{
	struct sock *sk = sock->sk;
	bool before = inet_test_bit(FREEBIND, sk);
	int error;

	inet_set_bit(FREEBIND, sk);
	error = ops->bind(sock, uaddr, length);
	if (!before)
		inet_clear_bit(FREEBIND, sk);
	return error;
}

/*
 * An address that means something on one network only. The kernel wants a device of its own to
 * look for it on, and the socket is for the host's network afterwards.
 */
static int bind_on_one(struct socket *sock, const struct proto_ops *ops,
		       const struct sockaddr_in6 *uaddr, int length)
{
	struct sock *sk = sock->sk;
	int before = READ_ONCE(sk->sk_bound_dev_if);
	int number = uaddr->sin6_scope_id ?: before;
	struct sockaddr_in6 within = *uaddr;
	int error;

	if (!is_hosts(&uaddr->sin6_addr, true, hosted_network_index(number)) ||
	    !hosted_network_index(number))
		return ops->bind(sock, (struct sockaddr *)&within, length);
	within.sin6_scope_id = LOOPBACK_IFINDEX;
	error = bind_freely(sock, ops, (struct sockaddr *)&within, sizeof(within));
	lock_sock(sk);
	if (!error)
		WRITE_ONCE(sk->sk_bound_dev_if, number);
	else if (sk->sk_bound_dev_if == LOOPBACK_IFINDEX)
		WRITE_ONCE(sk->sk_bound_dev_if, before);
	release_sock(sk);
	return error;
}

int hosted_network_bind(struct socket *sock, const struct proto_ops *ops,
			struct sockaddr *uaddr, int length)
{
	struct sockaddr_in6 *v6 = (struct sockaddr_in6 *)uaddr;
	struct sockaddr_in *v4 = (struct sockaddr_in *)uaddr;
	bool hosts = false;

	if (!net_eq(sock_net(sock->sk), &init_net) || length < (int)sizeof(*v4))
		return ops->bind(sock, uaddr, length);
	if (uaddr->sa_family == AF_INET) {
		hosts = is_hosts(&v4->sin_addr, false, 0);
	} else if (uaddr->sa_family == AF_INET6 && length >= SIN6_LEN_RFC2133) {
		if (ipv6_addr_v4mapped(&v6->sin6_addr))
			hosts = is_hosts(&v6->sin6_addr.s6_addr32[3], false, 0);
		else if (!(ipv6_addr_type(&v6->sin6_addr) & IPV6_ADDR_LINKLOCAL))
			hosts = is_hosts(&v6->sin6_addr, true, 0);
		else if (length >= (int)sizeof(*v6))
			return bind_on_one(sock, ops, v6, length);
	}
	return hosts ? bind_freely(sock, ops, uaddr, length) : ops->bind(sock, uaddr, length);
}

static int __init network_start(void)
{
	/* The host may have said already that there is another list. */
	hosted_network_interrupt();
	flush_work(&look_work);
	return rtnl_register_many(answers);
}
device_initcall(network_start);

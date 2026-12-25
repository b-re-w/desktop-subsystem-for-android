/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_NETWORK_H
#define _HOSTED_NET_NETWORK_H

/* The host's networks, as programs of the guest see them (network.c). */

#include <linux/if.h>
#include <linux/in6.h>
#include <linux/net.h>
#include <linux/netdevice.h>
#include <linux/netlink.h>
#include <net/flow.h>

/*
 * The guest's number for the host's network `index`, and back. The guest's own devices are
 * counted from 1 and never come so far. 0 is no network, and so is what is not one of the host's.
 */
#define HOSTED_NETWORK_FIRST	(1U << 20)

static inline int hosted_network_number(unsigned int index)
{
	return index ? HOSTED_NETWORK_FIRST + index : 0;
}

static inline unsigned int hosted_network_index(int number)
{
	return number > (int)HOSTED_NETWORK_FIRST ? number - HOSTED_NETWORK_FIRST : 0;
}

/*
 * bind() of a socket whose own functions are `ops`, at an address that may be one of the host's,
 * which the kernel has on no device.
 */
int hosted_network_bind(struct socket *sock, const struct proto_ops *ops,
			struct sockaddr *uaddr, int length);

/*
 * The host's network that has the address, or the one it would rather reach the internet by for 0.
 * 0: there is none.
 */
unsigned int hosted_network_at(__be32 address);

/*
 * The host's network that has the address at `bytes`, or the one it would rather reach the internet
 * by, as a device: only its name and its number mean anything. NULL: the host has no network. The
 * device stays.
 */
struct net_device *hosted_network_device(const void *bytes, bool ipv6);

/*
 * The address by which the computer is known on the network it would rather reach the internet by, in
 * the first bytes. Whether it has one of that kind, which means something on every network.
 */
bool hosted_network_address(struct in6_addr *address, bool ipv6);

/* Whether the host has a network of that index. */
bool hosted_network_is(unsigned int index);

/* What is asked of a network by its name or number. -ENOIOCTLCMD: it is not about the host's. */
int hosted_network_ioctl(struct socket *sock, unsigned int cmd, unsigned long arg);

/* The kernel's own dev_ifconf(), and what is called instead of it. */
int __real_dev_ifconf(struct net *net, struct ifconf __user *user);
int __wrap_dev_ifconf(struct net *net, struct ifconf __user *user);

/* What rules about packets ask of an address: whether it is this computer's own. */
unsigned int __real_inet_dev_addr_type(struct net *net, const struct net_device *dev, __be32 addr);
unsigned int __wrap_inet_dev_addr_type(struct net *net, const struct net_device *dev, __be32 addr);
unsigned int __real_inet_addr_type_dev_table(struct net *net, const struct net_device *dev,
					     __be32 addr);
unsigned int __wrap_inet_addr_type_dev_table(struct net *net, const struct net_device *dev,
					     __be32 addr);
int __real___nf_ip6_route(struct net *net, struct dst_entry **dst, struct flowi *fl, bool strict);
int __wrap___nf_ip6_route(struct net *net, struct dst_entry **dst, struct flowi *fl, bool strict);

/* Where rtnetlink begins an answer in parts, and where it goes through what it was sent. */
int __real___netlink_dump_start(struct sock *ssk, struct sk_buff *skb, const struct nlmsghdr *nlh,
				struct netlink_dump_control *control);
int __wrap___netlink_dump_start(struct sock *ssk, struct sk_buff *skb, const struct nlmsghdr *nlh,
				struct netlink_dump_control *control);
int __real_netlink_rcv_skb(struct sk_buff *skb,
			   int (*cb)(struct sk_buff *, struct nlmsghdr *, struct netlink_ext_ack *));
int __wrap_netlink_rcv_skb(struct sk_buff *skb,
			   int (*cb)(struct sk_buff *, struct nlmsghdr *, struct netlink_ext_ack *));

#endif

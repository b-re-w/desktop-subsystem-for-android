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
 *
 * Each network is also a link: the kernel's answer to who asks for its links, or for its IPv4 or
 * IPv6 addresses alone, goes on with the host's after its own, and /sys/class/net has a folder for
 * each network. The kernel answers those questions in functions of its own that nothing calls
 * through a table of ours, so the calls that begin such an answer and that take a question in
 * come here first (--wrap, arch/hosted/Makefile), and the kernel's source is not changed.
 */

#include <linux/if.h>
#include <linux/if_addr.h>
#include <linux/if_arp.h>
#include <linux/inetdevice.h>
#include <linux/init.h>
#include <linux/kernfs.h>
#include <linux/netdevice.h>
#include <linux/netlink.h>
#include <linux/rcupdate.h>
#include <linux/rtnetlink.h>
#include <linux/seq_file.h>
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

#include "../../../fs/sysfs/sysfs.h"
#include "link.h"
#include "network.h"

/* What each network is like as a link, as rtnetlink tells it, and as its folder does. */
#define LINK_FLAGS	(IFF_UP | IFF_RUNNING | IFF_LOWER_UP | IFF_BROADCAST | IFF_MULTICAST)
#define FOLDER_FLAGS	(IFF_UP | IFF_BROADCAST | IFF_MULTICAST)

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

static const struct hosted_network *network(const char *name, int number, bool v4);

/*
 * /sys/class/net, and a folder there for each network by its index. The kernel's own devices are
 * links to theirs; the host's networks have no device, so their folders are there themselves.
 */
static struct kernfs_node *class_net;
static DEFINE_XARRAY(folders);

/* The files of each folder, which say what the network is like when they are read. */
enum told { ADDRESS, ADDR_LEN, CARRIER, FLAGS, IFINDEX, IFLINK, MTU, OPERSTATE, TYPE, TOLD };

static const char *const told_names[TOLD] = {
	[ADDRESS] = "address", [ADDR_LEN] = "addr_len", [CARRIER] = "carrier",
	[FLAGS] = "flags", [IFINDEX] = "ifindex", [IFLINK] = "iflink", [MTU] = "mtu",
	[OPERSTATE] = "operstate", [TYPE] = "type",
};

static int show(struct seq_file *sf, void *v)
{
	struct kernfs_open_file *of = sf->private;
	unsigned long file = (unsigned long)of->kn->priv;
	const struct hosted_network *it;
	int number = hosted_network_number(file / TOLD);

	guard(rcu)();
	it = network(NULL, number, false);
	if (!it)
		return -ENODEV;
	switch (file % TOLD) {
	case ADDRESS:
		/* It has none that the guest knows of, as addr_len says. */
		seq_putc(sf, '\n');
		break;
	case ADDR_LEN:
		seq_puts(sf, "0\n");
		break;
	case CARRIER:
		seq_puts(sf, "1\n");
		break;
	case FLAGS:
		seq_printf(sf, "%#x\n", FOLDER_FLAGS);
		break;
	case IFINDEX:
	case IFLINK:
		seq_printf(sf, "%d\n", number);
		break;
	case MTU:
		seq_printf(sf, "%u\n", min_t(u32, it->mtu, INT_MAX));
		break;
	case OPERSTATE:
		seq_puts(sf, "up\n");
		break;
	case TYPE:
		seq_printf(sf, "%d\n", ARPHRD_NONE);
		break;
	}
	return 0;
}

static const struct kernfs_ops told_ops = {
	.seq_show = show,
};

/* The folder of a network that came, or of one that has another name now. Only look() calls it. */
static void have_folder(const struct hosted_network *it, bool renamed)
{
	struct kernfs_node *folder = xa_load(&folders, it->index), *file;
	unsigned long i;

	if (!class_net)
		return;
	if (folder) {
		if (renamed)
			kernfs_rename_ns(folder, class_net, it->name, &init_net);
		return;
	}
	/* A device of the kernel's own may have the name. Its folder is the kernel's. */
	folder = kernfs_create_dir_ns(class_net, it->name, 0755, GLOBAL_ROOT_UID, GLOBAL_ROOT_GID,
				      NULL, &init_net);
	if (IS_ERR(folder))
		return;
	for (i = 0; i < TOLD; i++) {
		file = __kernfs_create_file(folder, told_names[i], S_IFREG | 0444, GLOBAL_ROOT_UID,
					    GLOBAL_ROOT_GID, PAGE_SIZE, &told_ops,
					    (void *)(it->index * TOLD + i), NULL, NULL);
		if (IS_ERR(file)) {
			kernfs_remove(folder);
			return;
		}
	}
	kernfs_get(folder);
	if (xa_err(xa_store(&folders, it->index, folder, GFP_KERNEL))) {
		kernfs_remove(folder);
		kernfs_put(folder);
	}
}

static void lose_folder(unsigned int index)
{
	struct kernfs_node *folder = xa_erase(&folders, index);

	if (folder) {
		kernfs_remove(folder);
		kernfs_put(folder);
	}
}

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

/*
 * The host's addresses of `family`, or of every family with AF_UNSPEC, in an answer to who wants
 * them all (RTM_GETADDR), from the place `*at` in the list on. `*at` is where it got to.
 */
static int put_addresses(struct sk_buff *skb, struct netlink_callback *cb, int family, long *at)
{
	struct ifaddrmsg *asks = nlmsg_payload(cb->nlh, sizeof(*asks));
	unsigned int wanted = cb->strict_check && asks ? asks->ifa_index : 0;
	const struct hosted_network *it;
	const struct networks *list;
	int error = 0;

	if (!net_eq(sock_net(skb->sk), &init_net))
		return 0;
	rcu_read_lock();
	list = rcu_dereference(networks);
	if (list) {
		cb->seq = list->sequence;
		for (; *at < list->count; ++*at) {
			it = &list->each[*at];
			if ((wanted && wanted != hosted_network_number(it->index)) ||
			    (family != AF_UNSPEC && family != (it->ipv6 ? AF_INET6 : AF_INET)))
				continue;
			error = put_network(skb, it, RTM_NEWADDR, NETLINK_CB(cb->skb).portid,
					    cb->nlh->nlmsg_seq, cb);
			if (error)
				break;
		}
	}
	rcu_read_unlock();
	return error;
}

/* Part of the answer to who wants all addresses of every family. */
static int dump(struct sk_buff *skb, struct netlink_callback *cb)
{
	return put_addresses(skb, cb, AF_UNSPEC, &cb->args[0]);
}

static const struct rtnl_msg_handler answers[] __initconst = {
	{ .protocol = ANSWERS_AS, .msgtype = RTM_GETADDR, .dumpit = dump },
};

/* One network as a link in the words of rtnetlink. `cb` is of the question it answers in part. */
static int put_link(struct sk_buff *skb, const struct hosted_network *it, int event, u32 portid,
		    u32 seq, struct netlink_callback *cb)
{
	struct nlmsghdr *header;
	struct ifinfomsg *says;

	header = nlmsg_put(skb, portid, seq, event, sizeof(*says), cb ? NLM_F_MULTI : 0);
	if (!header)
		return -EMSGSIZE;
	says = nlmsg_data(header);
	memset(says, 0, sizeof(*says));
	says->ifi_family = AF_UNSPEC;
	/* The host does not say what hardware a network is on, nor its address there. */
	says->ifi_type = ARPHRD_NONE;
	says->ifi_index = hosted_network_number(it->index);
	says->ifi_flags = event == RTM_DELLINK ? 0 : LINK_FLAGS;
	if (nla_put_string(skb, IFLA_IFNAME, it->name) ||
	    nla_put_u32(skb, IFLA_MTU, min_t(u32, it->mtu, INT_MAX)) ||
	    nla_put_u32(skb, IFLA_TXQLEN, 0) ||
	    nla_put_u8(skb, IFLA_OPERSTATE, event == RTM_DELLINK ? IF_OPER_DOWN : IF_OPER_UP) ||
	    nla_put_u8(skb, IFLA_LINKMODE, IF_LINK_MODE_DEFAULT) ||
	    nla_put_u8(skb, IFLA_CARRIER, event != RTM_DELLINK)) {
		nlmsg_cancel(skb, header);
		return -EMSGSIZE;
	}
	if (cb)
		nl_dump_check_consistent(cb, header);
	nlmsg_end(skb, header);
	return 0;
}

/* The first address in the list on the network `index`: each link is told of once. */
static const struct hosted_network *link_of(const struct networks *list, unsigned int index)
{
	unsigned int i;

	for (i = 0; list && i < list->count; i++)
		if (list->each[i].index == index)
			return &list->each[i];
	return NULL;
}

/* The host's networks as links, from the place `*at` in the list on, as put_addresses(). */
static int put_links(struct sk_buff *skb, struct netlink_callback *cb, long *at)
{
	const struct hosted_network *it;
	const struct networks *list;
	int error = 0;

	rcu_read_lock();
	list = rcu_dereference(networks);
	if (list) {
		cb->seq = list->sequence;
		for (; *at < list->count; ++*at) {
			it = &list->each[*at];
			if (link_of(list, it->index) != it)
				continue;
			error = put_link(skb, it, RTM_NEWLINK, NETLINK_CB(cb->skb).portid,
					 cb->nlh->nlmsg_seq, cb);
			if (error)
				break;
		}
	}
	rcu_read_unlock();
	return error;
}

/* What is told to those that listen for changes of addresses and of links. */
static void tell(const struct hosted_network *it, int event)
{
	bool link = event == RTM_NEWLINK || event == RTM_DELLINK;
	u32 group = link ? RTNLGRP_LINK : it->ipv6 ? RTNLGRP_IPV6_IFADDR : RTNLGRP_IPV4_IFADDR;
	struct sk_buff *skb = nlmsg_new(NLMSG_DEFAULT_SIZE, GFP_KERNEL);
	int error = -ENOBUFS;

	if (skb)
		error = link ? put_link(skb, it, event, 0, 0, NULL) :
			       put_network(skb, it, event, 0, 0, NULL);
	if (error) {
		kfree_skb(skb);
		rtnl_set_sk_err(&init_net, group, error);
		return;
	}
	rtnl_notify(skb, &init_net, 0, group, NULL, GFP_KERNEL);
}

/*
 * The questions whose kernel answers go on with the host's: all links, and all addresses of IPv4 or
 * of IPv6. The kernel's own function for each is known by the first question of its kind.
 */
enum asked { LINKS, V4, V6, ASKED };

static rtnl_dumpit_func kernels[ASKED];

/* The places in a question's state that none of those kernel functions uses. */
#define OURS_NOW	4	/* 0 while the kernel's own answer goes on */
#define OURS_AT		5	/* how far into the host's list the answer came */

/* Whether the question asks only about what another namespace or another kind of link has. */
static bool for_others(const struct nlmsghdr *nlh, enum asked asked)
{
	static const int others[] = { IFLA_MASTER, IFLA_LINKINFO, IFLA_TARGET_NETNSID };
	int header = asked == LINKS ? sizeof(struct ifinfomsg) : sizeof(struct ifaddrmsg);
	unsigned int i;

	if (nlmsg_len(nlh) < header)
		return false;
	if (asked != LINKS)
		return nlmsg_find_attr(nlh, header, IFA_TARGET_NETNSID);
	for (i = 0; i < ARRAY_SIZE(others); i++)
		if (nlmsg_find_attr(nlh, header, others[i]))
			return true;
	return false;
}

/* Whether a question that names one network names one of the host's. */
static bool names_hosts(const struct netlink_callback *cb)
{
	const struct ifaddrmsg *asks = nlmsg_payload(cb->nlh, sizeof(*asks));

	return cb->strict_check && asks && hosted_network_is(hosted_network_index(asks->ifa_index));
}

static int after_kernel(struct sk_buff *skb, struct netlink_callback *cb, enum asked asked)
{
	rtnl_dumpit_func kernel;
	int error;

	if (!cb->args[OURS_NOW]) {
		kernel = READ_ONCE(kernels[asked]);
		error = kernel(skb, cb);
		/* The kernel has no device of such a number, and the host's answer is all. */
		if (error == -ENODEV && asked != LINKS && names_hosts(cb))
			error = 0;
		/* More of the kernel's own is to come, or the question was wrong. */
		if (error)
			return error;
		cb->args[OURS_NOW] = 1;
		/* Whether the host's list changed during the answer is a question of its own. */
		cb->prev_seq = 0;
	}
	if (!net_eq(sock_net(skb->sk), &init_net) || for_others(cb->nlh, asked))
		return 0;
	if (asked == LINKS)
		return put_links(skb, cb, &cb->args[OURS_AT]);
	return put_addresses(skb, cb, asked == V4 ? AF_INET : AF_INET6, &cb->args[OURS_AT]);
}

static int links_after_kernel(struct sk_buff *skb, struct netlink_callback *cb)
{
	return after_kernel(skb, cb, LINKS);
}

static int v4_after_kernel(struct sk_buff *skb, struct netlink_callback *cb)
{
	return after_kernel(skb, cb, V4);
}

static int v6_after_kernel(struct sk_buff *skb, struct netlink_callback *cb)
{
	return after_kernel(skb, cb, V6);
}

static const rtnl_dumpit_func afters[ASKED] = {
	links_after_kernel, v4_after_kernel, v6_after_kernel,
};

/* Which of those the question is, if any. `control` is how the kernel is to answer it. */
static enum asked asked_of(const struct nlmsghdr *nlh, const struct netlink_dump_control *control)
{
	const struct rtgenmsg *asks = nlmsg_payload(nlh, sizeof(*asks));

	if (!asks)
		return ASKED;
	switch (nlh->nlmsg_type) {
	case RTM_GETLINK:
		/* Of the kernel's answers to it, only the one with every device sends its end apart. */
		return control->flags & RTNL_FLAG_DUMP_SPLIT_NLM_DONE ? LINKS : ASKED;
	case RTM_GETADDR:
		return asks->rtgen_family == AF_INET ? V4 : asks->rtgen_family == AF_INET6 ? V6 : ASKED;
	}
	return ASKED;
}

/*
 * An answer of rtnetlink in parts begins. Where the kernel's own function for the question is one
 * of those above, the answer is ours instead: the kernel's and then the host's. The kernel
 * calls its function itself, or through one that takes its lock first, which then has it in `data`.
 */
int __wrap___netlink_dump_start(struct sock *ssk, struct sk_buff *skb, const struct nlmsghdr *nlh,
				struct netlink_dump_control *control)
{
	rtnl_dumpit_func kernel = control->data ? (rtnl_dumpit_func)control->data : control->dump;
	enum asked asked;

	if (ssk->sk_protocol != NETLINK_ROUTE || !net_eq(sock_net(ssk), &init_net))
		goto real;
	asked = asked_of(nlh, control);
	if (asked == ASKED)
		goto real;
	if (cmpxchg(&kernels[asked], NULL, kernel) && READ_ONCE(kernels[asked]) != kernel)
		goto real;
	if (control->data)
		control->data = afters[asked];
	else
		control->dump = afters[asked];
real:
	return __real___netlink_dump_start(ssk, skb, nlh, control);
}

/* What the kernel's rtnetlink does with each message it is sent. */
static int (*route_asked)(struct sk_buff *skb, struct nlmsghdr *nlh,
			  struct netlink_ext_ack *extack);

/* RTM_GETLINK for one of the host's networks by its number or its name. -ENODEV: for none. */
static int answer_link(struct sk_buff *skb, struct nlmsghdr *nlh)
{
	struct ifinfomsg *asks = nlmsg_payload(nlh, sizeof(*asks));
	char name[IFNAMSIZ] = "";
	const struct hosted_network *it;
	struct nlattr *named;
	struct sk_buff *says;
	int error;

	if (!asks || asks->ifi_index < 0 || nlmsg_find_attr(nlh, sizeof(*asks), IFLA_TARGET_NETNSID))
		return -ENODEV;
	if (!asks->ifi_index) {
		named = nlmsg_find_attr(nlh, sizeof(*asks), IFLA_IFNAME);
		if (!named || nla_strscpy(name, named, sizeof(name)) < 0)
			return -ENODEV;
	}
	says = nlmsg_new(NLMSG_DEFAULT_SIZE, GFP_KERNEL);
	if (!says)
		return -ENOBUFS;
	rcu_read_lock();
	/* A device of the kernel's own of that name is the kernel's to tell of. */
	if (asks->ifi_index || !dev_get_by_name_rcu(&init_net, name)) {
		it = network(asks->ifi_index ? NULL : name, asks->ifi_index, false);
		error = it ? put_link(says, it, RTM_NEWLINK, NETLINK_CB(skb).portid,
				      nlh->nlmsg_seq, NULL) : -ENODEV;
	} else {
		error = -ENODEV;
	}
	rcu_read_unlock();
	if (error) {
		kfree_skb(says);
		return error;
	}
	return rtnl_unicast(says, &init_net, NETLINK_CB(skb).portid);
}

static int ask_route(struct sk_buff *skb, struct nlmsghdr *nlh, struct netlink_ext_ack *extack)
{
	int error;

	if (nlh->nlmsg_type == RTM_GETLINK && !(nlh->nlmsg_flags & NLM_F_DUMP)) {
		error = answer_link(skb, nlh);
		if (error != -ENODEV)
			return error;
	}
	return route_asked(skb, nlh, extack);
}

/* The messages a program sent to a kernel socket of netlink, which the kernel then goes through. */
int __wrap_netlink_rcv_skb(struct sk_buff *skb,
			   int (*cb)(struct sk_buff *, struct nlmsghdr *, struct netlink_ext_ack *))
{
	if (skb->sk && skb->sk->sk_protocol == NETLINK_ROUTE &&
	    net_eq(sock_net(skb->sk), &init_net) &&
	    (cmpxchg(&route_asked, NULL, cb) == NULL || READ_ONCE(route_asked) == cb))
		return __real_netlink_rcv_skb(skb, ask_route);
	return __real_netlink_rcv_skb(skb, cb);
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
	const struct hosted_network *known, *it;
	unsigned int i;

	/* Before anybody hears of an address, the processes are asked for sockets there. */
	hosted_links_seek();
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
	/* A link that went is told of after its addresses, and one that came before them. */
	for (i = 0; before && i < before->count; i++) {
		it = &before->each[i];
		if (link_of(before, it->index) == it && !link_of(now, it->index)) {
			lose_folder(it->index);
			tell(it, RTM_DELLINK);
		}
	}
	for (i = 0; i < now->count; i++) {
		it = &now->each[i];
		if (link_of(now, it->index) != it)
			continue;
		known = link_of(before, it->index);
		have_folder(it, known && strcmp(known->name, it->name));
		if (!known || strcmp(known->name, it->name) || known->mtu != it->mtu)
			tell(it, RTM_NEWLINK);
	}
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

/* What the kernel says of an address: one of the host's is this computer's own, on `index` or any. */
static unsigned int kind_of(struct net *net, __be32 address, unsigned int index, unsigned int said)
{
	if (said == RTN_UNICAST && net_eq(net, &init_net) && is_hosts(&address, false, index))
		return RTN_LOCAL;
	return said;
}

/*
 * Rules about packets ask these two whether an address is this computer's, as Docker's do for a port
 * that is published at one address.
 */
unsigned int __wrap_inet_dev_addr_type(struct net *net, const struct net_device *dev, __be32 addr)
{
	unsigned int said = __real_inet_dev_addr_type(net, dev, addr);

	if (dev && !hosted_network_index(dev->ifindex))
		return said;
	return kind_of(net, addr, dev ? hosted_network_index(dev->ifindex) : 0, said);
}

unsigned int __wrap_inet_addr_type_dev_table(struct net *net, const struct net_device *dev,
					     __be32 addr)
{
	return kind_of(net, addr, 0, __real_inet_addr_type_dev_table(net, dev, addr));
}

#if IS_ENABLED(CONFIG_NETFILTER) && IS_BUILTIN(CONFIG_IPV6)
/* For IPv6 they look at the way there. One to this computer is the same for all of its addresses. */
int __wrap___nf_ip6_route(struct net *net, struct dst_entry **dst, struct flowi *fl, bool strict)
{
	struct flowi own;

	if (!net_eq(net, &init_net) || !is_hosts(&fl->u.ip6.daddr, true, 0))
		return __real___nf_ip6_route(net, dst, fl, strict);
	own = *fl;
	own.u.ip6.daddr = in6addr_loopback;
	return __real___nf_ip6_route(net, dst, &own, strict);
}
#endif

bool hosted_network_address(struct in6_addr *address, bool ipv6)
{
	const struct networks *list;
	unsigned int i;

	guard(rcu)();
	list = rcu_dereference(networks);
	for (i = 0; list && i < list->count; i++) {
		if (list->each[i].ipv6 != ipv6)
			continue;
		if (ipv6 && (ipv6_addr_type((const struct in6_addr *)list->each[i].bytes) &
			     IPV6_ADDR_LINKLOCAL))
			continue;
		memcpy(address, list->each[i].bytes, sizeof(*address));
		return true;
	}
	return false;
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
	/* The kernel made the folder of its network devices when its networking began. */
	class_net = kernfs_walk_and_get(sysfs_root_kn, "class/net");
	/* The host may have said already that there is another list. */
	hosted_network_interrupt();
	flush_work(&look_work);
	return rtnl_register_many(answers);
}
device_initcall(network_start);

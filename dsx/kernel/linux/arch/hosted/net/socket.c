// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * TCP connections that leave the guest.
 *
 * A program asks this kernel for a socket and for a connection as ever, and everything that
 * decides whether it may has its say here: the security policy, the programs of its control
 * group, the rights of its user. A connection to an address that is not the guest's own is then
 * one of the host's: the program's host process makes a socket, and the host connects it. The
 * guest has no network device for it and makes no packet, and to the host it is the program that
 * reaches the network.
 *
 * Connections within the guest stay this kernel's own, so a socket is the kernel's until it is
 * connected to somewhere else, and again after it is disconnected. The kernel's TCP takes a
 * socket of the host's for one that is closed (sk_state stays TCP_CLOSE), and so has no timer
 * for it and sends nothing. What state it is in is in `sock->state` and with the host.
 */

#include <linux/bpf-cgroup.h>
#include <linux/init.h>
#include <linux/inetdevice.h>
#include <linux/net.h>
#include <linux/sched/signal.h>
#include <linux/sockios.h>
#include <linux/splice.h>
#include <linux/tcp.h>
#include <linux/uaccess.h>
#include <net/addrconf.h>
#include <net/inet_common.h>
#include <net/ipv6.h>
#include <net/sock.h>
#include <net/tcp.h>
#include <net/transp_v6.h>

#include <asm/host.h>
#include <asm/ioctls.h>

#include "link.h"

/* What a TCP socket has here after what the kernel's TCP has of it. */
struct outside {
	unsigned long link;	/* the host's number for the connection, 0 for none */
};

/* The same place whether the socket is one for IPv6 or not: a socket may stop being one. */
#define OUTSIDE_AT	ALIGN(MAX(sizeof(struct tcp_sock), sizeof(struct tcp6_sock)), \
			      __alignof__(struct outside))

static struct proto_ops outside_ops[2];	/* for IPv4 and for IPv6 */
static int (*kernel_init[2])(struct sock *sk);

static struct outside *outside(struct sock *sk)
{
	return (struct outside *)((char *)sk + OUTSIDE_AT);
}

static unsigned long link_of(struct sock *sk)
{
	return READ_ONCE(outside(sk)->link);
}

/* What the kernel does with such a socket. */
static const struct proto_ops *own(struct socket *sock)
{
	return sock->ops->family == PF_INET6 ? &inet6_stream_ops : &inet_stream_ops;
}

/*
 * The address `uaddr` as the host has it, when it is for the host to reach: neither one of the
 * guest's own nor one that the kernel has something to say about first.
 */
static bool leaves(struct sock *sk, struct sockaddr *uaddr, int length, struct hosted_address *to)
{
	struct sockaddr_in *v4 = (struct sockaddr_in *)uaddr;
	struct sockaddr_in6 *v6 = (struct sockaddr_in6 *)uaddr;
	struct net *net = sock_net(sk);
	__be32 address;
	int kind;

	memset(to, 0, sizeof(*to));
	if (!net_eq(net, &init_net) || length < (int)sizeof(uaddr->sa_family) ||
	    uaddr->sa_family != sk->sk_family)
		return false;
	if (sk->sk_family == PF_INET) {
		if (length < (int)sizeof(*v4))
			return false;
		address = v4->sin_addr.s_addr;
		to->port = ntohs(v4->sin_port);
	} else {
		if (length < SIN6_LEN_RFC2133)
			return false;
		to->port = ntohs(v6->sin6_port);
		kind = ipv6_addr_type(&v6->sin6_addr);
		if (kind != IPV6_ADDR_MAPPED) {
			if (!(kind & IPV6_ADDR_UNICAST) || (kind & IPV6_ADDR_LOOPBACK) ||
			    ipv6_chk_addr(net, &v6->sin6_addr, NULL, 0))
				return false;
			to->ipv6 = 1;
			memcpy(to->bytes, &v6->sin6_addr, sizeof(v6->sin6_addr));
			if (length >= (int)sizeof(*v6))
				to->scope = v6->sin6_scope_id;
			return true;
		}
		if (ipv6_only_sock(sk))
			return false;
		address = v6->sin6_addr.s6_addr32[3];
	}
	memcpy(to->bytes, &address, sizeof(address));
	return !ipv4_is_zeronet(address) && inet_addr_type(net, address) == RTN_UNICAST;
}

/* What a program may have set before the connection was made, and after. */
static void pass_settings(struct sock *sk, unsigned long link)
{
	hosted_host->link_set(link, HOSTED_SOCKET_NODELAY,
			      !!(tcp_sk(sk)->nonagle & TCP_NAGLE_OFF));
	hosted_host->link_set(link, HOSTED_SOCKET_KEEPALIVE, sock_flag(sk, SOCK_KEEPOPEN) ?
			      max(keepalive_time_when(tcp_sk(sk)) / HZ, 1) : 0);
}

/* The other side's address is what getpeername() says from here on. */
static void note_peer(struct sock *sk, const struct hosted_address *to)
{
	__be32 address;

	inet_sk(sk)->inet_dport = htons(to->port);
	if (to->ipv6) {
		memcpy(&sk->sk_v6_daddr, to->bytes, sizeof(sk->sk_v6_daddr));
		return;
	}
	memcpy(&address, to->bytes, sizeof(address));
	inet_sk(sk)->inet_daddr = address;
	if (sk->sk_family == PF_INET6)
		ipv6_addr_set_v4mapped(address, &sk->sk_v6_daddr);
}

/*
 * This side's address likewise. The one the socket was bound to stays as it is: the kernel finds
 * by it what it has noted of the port.
 */
static void note_here(struct sock *sk, unsigned long link)
{
	struct hosted_address here;
	__be32 address;

	if (hosted_host->socket_here(link, &here))
		return;
	inet_sk(sk)->inet_sport = htons(here.port);
	if (here.ipv6) {
		memcpy(&inet6_sk(sk)->saddr, here.bytes, sizeof(here.bytes));
		return;
	}
	memcpy(&address, here.bytes, sizeof(address));
	inet_sk(sk)->inet_saddr = address;
	if (sk->sk_family == PF_INET6)
		ipv6_addr_set_v4mapped(address, &inet6_sk(sk)->saddr);
}

/* Whether the connection is made. Whoever asks first after it was notes it. Socket locked. */
static bool made(struct socket *sock, unsigned long link)
{
	if (sock->state == SS_CONNECTING && link == link_of(sock->sk) &&
	    (hosted_host->link_state(link) & HOSTED_LINK_MADE)) {
		note_here(sock->sk, link);
		sock->state = SS_CONNECTED;
	}
	return sock->state == SS_CONNECTED;
}

static void let_go(struct sock *sk)
{
	unsigned long link = link_of(sk);

	if (!link)
		return;
	hosted_link_leave(link);
	WRITE_ONCE(outside(sk)->link, 0);
	if (sock_flag(sk, SOCK_LINGER) && !sk->sk_lingertime)
		hosted_host->link_set(link, HOSTED_SOCKET_RESET, 1);
	hosted_host->link_close(link);
}

/* The socket is one that was never connected. Socket locked. */
static int disconnect(struct socket *sock, int flags)
{
	struct sock *sk = sock->sk;
	int error;

	let_go(sk);
	sk->sk_disconnects++;
	error = sk->sk_prot->disconnect(sk, flags);
	inet_sk(sk)->inet_sport = htons(inet_sk(sk)->inet_num);
	sock->state = error ? SS_DISCONNECTING : SS_UNCONNECTED;
	return error;
}

static int begin(struct socket *sock, const struct hosted_address *to)
{
	struct hosted_address from = { .ipv6 = to->ipv6 };
	struct sock *sk = sock->sk;
	long link;
	int error;

	/* A port the program chose is the one the other side is to see. */
	from.port = sk->sk_userlocks & SOCK_BINDPORT_LOCK ? inet_sk(sk)->inet_num : 0;
	link = hosted_host->socket_connect(current->thread.guest, from.port ? &from : NULL, to);
	if (link < 0)
		return link;
	error = hosted_link_join(sk, link);
	if (error) {
		hosted_host->link_close(link);
		return error;
	}
	WRITE_ONCE(outside(sk)->link, link);
	note_peer(sk, to);
	pass_settings(sk, link);
	sock->state = SS_CONNECTING;
	return 0;
}

/* Waits for the connection that is being made. `busy` is the error when it takes longer. */
static int await(struct socket *sock, int flags, int busy)
{
	struct sock *sk = sock->sk;
	unsigned long link = link_of(sk);
	long timeo = sock_sndtimeo(sk, flags & O_NONBLOCK);
	int error;

	error = hosted_link_wait(sk, link, &timeo, HOSTED_LINK_MADE | HOSTED_LINK_ENDED, 0);
	if (error)
		return error == -EAGAIN ? busy : error;
	/* Another thread may have disconnected the socket meanwhile. */
	if (link != link_of(sk))
		return -EPIPE;
	if (made(sock, link))
		return 0;
	error = hosted_link_error(sk, link) ?: -ECONNABORTED;
	disconnect(sock, flags);
	return error;
}

static int connect_locked(struct socket *sock, struct sockaddr *uaddr, int length, int flags)
{
	struct sock *sk = sock->sk;
	struct hosted_address to;
	int error;

	if (link_of(sk)) {
		if (length < (int)sizeof(uaddr->sa_family))
			return -EINVAL;
		if (uaddr->sa_family == AF_UNSPEC)
			return disconnect(sock, flags);
		if (made(sock, link_of(sk)))
			return -EISCONN;
		return sock->state == SS_CONNECTING ? await(sock, flags, -EALREADY) : -EINVAL;
	}
	/* Nothing of the host's is the kernel's own threads', which have no host process. */
	if (sock->state != SS_UNCONNECTED || sk->sk_state != TCP_CLOSE ||
	    !current->thread.guest || !leaves(sk, uaddr, length, &to))
		return __inet_stream_connect(sock, uaddr, length, flags, 0);
	if (BPF_CGROUP_PRE_CONNECT_ENABLED(sk)) {
		error = sk->sk_prot->pre_connect(sk, uaddr, length);
		if (error)
			return error;
		/* Such a program may send it elsewhere, but not back into the guest. */
		if (!leaves(sk, uaddr, length, &to))
			return -EADDRNOTAVAIL;
	}
	error = begin(sock, &to);
	return error ?: await(sock, flags, -EINPROGRESS);
}

static int outside_connect(struct socket *sock, struct sockaddr *uaddr, int length, int flags)
{
	int error;

	lock_sock(sock->sk);
	error = connect_locked(sock, uaddr, length, flags);
	release_sock(sock->sk);
	return error;
}

static int outside_bind(struct socket *sock, struct sockaddr *uaddr, int length)
{
	return link_of(sock->sk) ? -EINVAL : own(sock)->bind(sock, uaddr, length);
}

static int outside_release(struct socket *sock)
{
	struct sock *sk = sock->sk;

	if (sk && link_of(sk)) {
		lock_sock(sk);
		let_go(sk);
		release_sock(sk);
	}
	return own(sock)->release(sock);
}

static int outside_getname(struct socket *sock, struct sockaddr *uaddr, int peer)
{
	struct sock *sk = sock->sk;
	bool connected;

	if (!link_of(sk))
		return own(sock)->getname(sock, uaddr, peer);
	lock_sock(sk);
	connected = made(sock, link_of(sk));
	release_sock(sk);
	if (peer && !connected)
		return -ENOTCONN;
	/* 2 asks for the address whatever state the kernel's TCP has the socket in. */
	return own(sock)->getname(sock, uaddr, peer ? 2 : 0);
}

static __poll_t outside_poll(struct file *file, struct socket *sock, poll_table *wait)
{
	unsigned long link = link_of(sock->sk);

	if (!link)
		return own(sock)->poll(file, sock, wait);
	sock_poll_wait(file, sock, wait);
	return hosted_link_poll(sock->sk, link);
}

static int outside_ioctl(struct socket *sock, unsigned int cmd, unsigned long arg)
{
	unsigned long link = link_of(sock->sk), came, waits;
	int __user *to = (int __user *)arg;

	if (link) {
		hosted_host->link_counts(link, &came, &waits);
		switch (cmd) {
		case SIOCINQ:
			return put_user((int)came, to);
		case SIOCOUTQ:
		case SIOCOUTQNSD:
			return put_user((int)waits, to);
		}
	}
	return own(sock)->ioctl(sock, cmd, arg);
}

static int outside_shutdown(struct socket *sock, int how)
{
	struct sock *sk = sock->sk;
	unsigned long link;
	int error = 0;

	if (!link_of(sk))
		return own(sock)->shutdown(sock, how);
	if (how < SHUT_RD || how > SHUT_RDWR)
		return -EINVAL;
	lock_sock(sk);
	link = link_of(sk);
	if (!link) {
		error = -ENOTCONN;
	} else if (!made(sock, link)) {
		error = disconnect(sock, O_NONBLOCK);
	} else {
		WRITE_ONCE(sk->sk_shutdown, sk->sk_shutdown | (how + 1));
		if (sk->sk_shutdown & SEND_SHUTDOWN)
			hosted_host->link_finish(link);
		sk->sk_state_change(sk);
	}
	release_sock(sk);
	return error;
}

static int outside_setsockopt(struct socket *sock, int level, int name, sockptr_t value,
			      unsigned int length)
{
	struct sock *sk = sock->sk;
	int error = own(sock)->setsockopt(sock, level, name, value, length);

	if (!error && level == SOL_TCP && link_of(sk)) {
		lock_sock(sk);
		if (link_of(sk))
			pass_settings(sk, link_of(sk));
		release_sock(sk);
	}
	return error;
}

/* The kernel would say of every one that it is closed. */
static int outside_getsockopt(struct socket *sock, int level, int name, char __user *value,
			      int __user *length)
{
	unsigned long link = link_of(sock->sk), state;
	int error = own(sock)->getsockopt(sock, level, name, value, length);
	int given;
	u8 says;

	if (error || !link || level != SOL_TCP || name != TCP_INFO)
		return error;
	if (get_user(given, length))
		return -EFAULT;
	if (given < 1)
		return 0;
	BUILD_BUG_ON(offsetofend(struct tcp_info, tcpi_state) != 1);
	state = hosted_host->link_state(link);
	if (state & HOSTED_LINK_BROKEN)
		says = TCP_CLOSE;
	else if (!(state & HOSTED_LINK_MADE))
		says = TCP_SYN_SENT;
	else if (READ_ONCE(sock->sk->sk_shutdown) & SEND_SHUTDOWN)
		says = state & HOSTED_LINK_ENDED ? TCP_CLOSE : TCP_FIN_WAIT2;
	else
		says = state & HOSTED_LINK_ENDED ? TCP_CLOSE_WAIT : TCP_ESTABLISHED;
	return put_user(says, (u8 __user *)value);
}

static int outside_sendmsg(struct socket *sock, struct msghdr *msg, size_t size)
{
	struct sock *sk = sock->sk;
	struct hosted_address to;
	int error = 0;

	if (!link_of(sk)) {
		/* To connect and send in one: the host's sockets are connected first. */
		if ((msg->msg_flags & MSG_FASTOPEN) && msg->msg_name &&
		    leaves(sk, msg->msg_name, msg->msg_namelen, &to))
			return -EOPNOTSUPP;
		return own(sock)->sendmsg(sock, msg, size);
	}
	lock_sock(sk);
	if (link_of(sk) && !made(sock, link_of(sk)))
		error = await(sock, msg->msg_flags & MSG_DONTWAIT ? O_NONBLOCK : 0, -EAGAIN);
	release_sock(sk);
	return error ?: hosted_link_send(sk, link_of(sk), msg);
}

static int outside_recvmsg(struct socket *sock, struct msghdr *msg, size_t size, int flags)
{
	unsigned long link = link_of(sock->sk);

	if (!link || (flags & MSG_ERRQUEUE))
		return own(sock)->recvmsg(sock, msg, size, flags);
	msg->msg_namelen = 0;
	return hosted_link_receive(sock->sk, link, msg, size, flags);
}

static ssize_t outside_splice_read(struct socket *sock, loff_t *at, struct pipe_inode_info *pipe,
				   size_t length, unsigned int flags)
{
	if (!link_of(sock->sk))
		return own(sock)->splice_read(sock, at, pipe, length, flags);
	return copy_splice_read(sock->file, at, pipe, length, flags);
}

static void outside_splice_eof(struct socket *sock)
{
	if (!link_of(sock->sk))
		own(sock)->splice_eof(sock);
}

static int outside_mmap(struct file *file, struct socket *sock, struct vm_area_struct *vma)
{
	return link_of(sock->sk) ? -ENODEV : own(sock)->mmap(file, sock, vma);
}

/* SO_KEEPALIVE, which the kernel sets without asking the socket's own functions. */
static void outside_keepalive(struct sock *sk, int on)
{
	if (link_of(sk))
		hosted_host->link_set(link_of(sk), HOSTED_SOCKET_KEEPALIVE, on ?
				      max(keepalive_time_when(tcp_sk(sk)) / HZ, 1) : 0);
	else
		tcp_set_keepalive(sk, on);
}

static int init_v4(struct sock *sk)
{
	if (sk->sk_socket)
		sk->sk_socket->ops = &outside_ops[0];
	return kernel_init[0](sk);
}

static int init_v6(struct sock *sk)
{
	if (sk->sk_socket)
		sk->sk_socket->ops = &outside_ops[1];
	return kernel_init[1](sk);
}

static void __init take(int which, struct proto *proto, const struct proto_ops *ops,
			int (*init)(struct sock *sk))
{
	struct proto_ops *made = &outside_ops[which];

	*made = *ops;
	made->release = outside_release;
	made->bind = outside_bind;
	made->connect = outside_connect;
	made->getname = outside_getname;
	made->poll = outside_poll;
	made->ioctl = outside_ioctl;
	made->shutdown = outside_shutdown;
	made->setsockopt = outside_setsockopt;
	made->getsockopt = outside_getsockopt;
	made->sendmsg = outside_sendmsg;
	made->recvmsg = outside_recvmsg;
	made->splice_read = outside_splice_read;
	made->splice_eof = outside_splice_eof;
	made->mmap = outside_mmap;
	kernel_init[which] = proto->init;
	proto->init = init;
	proto->keepalive = outside_keepalive;
	proto->obj_size = OUTSIDE_AT + sizeof(struct outside);
}

/* Before the kernel makes room for sockets by what is said here. */
static int __init outside_start(void)
{
	take(0, &tcp_prot, &inet_stream_ops, init_v4);
	take(1, &tcpv6_prot, &inet6_stream_ops, init_v6);
	return 0;
}
core_initcall(outside_start);

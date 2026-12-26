// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Names that programs ask for.
 *
 * A program asks a server for a name, at port 53 of an address that the host gave it or that it
 * knows itself. The host answers instead, with its own resolver: so the names in its hosts file,
 * its filters and the networks it is on hold for the guest's programs too. The program's
 * own host process asks, or another run of what that one runs, as the host tells programs apart
 * by that.
 *
 * Two things are not the host's to answer. A question that the guest has a way of its own for
 * goes there, as to the server of a program's VPN (hosted_leaves()). And when a program of the
 * guest answers at that port of the guest itself, it is asked.
 *
 * In a stream, a program has a connection to who answers, like any other that leaves the guest
 * (socket.c), and its bytes are what that one speaks. Each datagram is a connection of its own
 * here, for one question and its answer, which comes to the socket as if the server had sent it.
 */

#include <linux/cred.h>
#include <linux/in.h>
#include <linux/net.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/uio.h>
#include <linux/unaligned.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>
#include <net/inet6_hashtables.h>
#include <net/inet_common.h>
#include <net/inet_hashtables.h>
#include <net/ipv6.h>
#include <net/sock.h>
#include <net/udp.h>

#include <asm/host.h>

#include "link.h"
#include "names.h"
#include "network.h"
#include "packet.h"

/* One datagram that asks, until it is answered. */
struct question {
	struct work_struct work;
	struct sock *sk;	/* who asks, */
	struct hosted_address to;
	void (*answered)(void *who, const void *answer, size_t length);	/* or without a socket */
	void *who;
	unsigned long link;
	u8 length[2];		/* the answer's, as it comes */
	u8 *answer;
	size_t got;		/* of both */
	bool whole;		/* that is all of it */
	bool over;
};

/* Those that wait, by the host's numbers. The interrupt holds its lock while it looks at one. */
static DEFINE_XARRAY_FLAGS(questions, XA_FLAGS_LOCK_IRQ);

/* Whether a program of the guest answers at the address, one of the guest's own for itself. */
static bool answers_here(struct sock *sk, const struct hosted_address *to)
{
	const struct in6_addr *v6 = (const struct in6_addr *)to->bytes;
	struct net *net = sock_net(sk);
	__be16 port = htons(to->port);
	struct sock *found;
	__be32 v4;

	memcpy(&v4, to->bytes, sizeof(v4));
	guard(rcu)();
	if (sk->sk_protocol == IPPROTO_UDP) {
		if (to->ipv6)
			return __udp6_lib_lookup(net, &in6addr_loopback, 0, v6, port,
						 LOOPBACK_IFINDEX, 0, net->ipv4.udp_table, NULL);
		return __udp4_lib_lookup(net, htonl(INADDR_LOOPBACK), 0, v4, port,
					 LOOPBACK_IFINDEX, 0, net->ipv4.udp_table, NULL);
	}
	if (to->ipv6)
		found = inet6_lookup_listener(net, NULL, 0, &in6addr_loopback, 0, v6, to->port,
					      LOOPBACK_IFINDEX, 0);
	else
		found = __inet_lookup_listener(net, NULL, 0, htonl(INADDR_LOOPBACK), 0, v4,
					       to->port, LOOPBACK_IFINDEX, 0);
	return found;
}

/* `uaddr` as the host has addresses. Whether it is one the socket can send to. */
static bool address_of(struct sock *sk, struct sockaddr *uaddr, int length,
		       struct hosted_address *to)
{
	struct sockaddr_in *v4 = (struct sockaddr_in *)uaddr;
	struct sockaddr_in6 *v6 = (struct sockaddr_in6 *)uaddr;

	memset(to, 0, sizeof(*to));
	if (length < (int)sizeof(uaddr->sa_family) || uaddr->sa_family != sk->sk_family)
		return false;
	if (sk->sk_family == PF_INET) {
		if (length < (int)sizeof(*v4))
			return false;
		to->port = ntohs(v4->sin_port);
		memcpy(to->bytes, &v4->sin_addr, sizeof(v4->sin_addr));
		return true;
	}
	if (length < SIN6_LEN_RFC2133)
		return false;
	to->port = ntohs(v6->sin6_port);
	if (ipv6_addr_v4mapped(&v6->sin6_addr)) {
		memcpy(to->bytes, &v6->sin6_addr.s6_addr32[3], sizeof(__be32));
		return !ipv6_only_sock(sk);
	}
	to->ipv6 = 1;
	memcpy(to->bytes, &v6->sin6_addr, sizeof(v6->sin6_addr));
	return true;
}

bool hosted_is_loopback(const struct hosted_address *to)
{
	__be32 v4;

	if (to->ipv6)
		return ipv6_addr_loopback((const struct in6_addr *)to->bytes);
	memcpy(&v4, to->bytes, sizeof(v4));
	return ipv4_is_loopback(v4);
}

bool hosted_asks_names(struct sock *sk, struct sockaddr *uaddr, int length, bool leaves,
		       struct hosted_address *to)
{
	int device = READ_ONCE(sk->sk_bound_dev_if);

	if (!uaddr) {
		if (inet_sk(sk)->inet_dport != htons(HOSTED_NAMES_PORT) ||
		    READ_ONCE(sk->sk_state) != TCP_ESTABLISHED)
			return false;
		hosted_peer(sk, to);
	} else if (!leaves && !address_of(sk, uaddr, length, to)) {
		return false;
	}
	if (to->port != HOSTED_NAMES_PORT)
		return false;
	if (leaves)
		return true;
	/* Not one that is for a device of the guest's. */
	if (device && device != LOOPBACK_IFINDEX && !hosted_network_index(device))
		return false;
	return net_eq(sock_net(sk), &init_net) && hosted_is_loopback(to) && !answers_here(sk, to);
}

/*
 * A thread of the program the socket is for. A service of the guest that asks for others
 * gives the socket to the user it asks for, where each program has a user of its own.
 */
static unsigned long thread_for(struct sock *sk)
{
	kuid_t user = sk_uid(sk);
	struct task_struct *task;
	unsigned long thread;

	if (uid_eq(user, current_uid()))
		return current->thread.guest;
	guard(rcu)();
	for_each_process(task) {
		thread = READ_ONCE(task->thread.guest);
		if (thread && uid_eq(task_uid(task), user))
			return thread;
	}
	return current->thread.guest;
}

bool hosted_asks_proxy(struct sock *sk, struct sockaddr *uaddr, int length,
		       struct hosted_address *to)
{
	int device = READ_ONCE(sk->sk_bound_dev_if);

	if (!address_of(sk, uaddr, length, to) || !hosted_is_proxy(to))
		return false;
	if (device && device != LOOPBACK_IFINDEX && !hosted_network_index(device))
		return false;
	return net_eq(sock_net(sk), &init_net) && !answers_here(sk, to);
}

bool hosted_is_proxy(const struct hosted_address *to)
{
	return to->port == HOSTED_PROXY_PORT && hosted_is_loopback(to);
}

long hosted_proxy_open(struct sock *sk)
{
	unsigned long thread = thread_for(sk);
	long link = hosted_host->proxy_open(thread);

	/* It may have ended meanwhile. One that asks too much is answered for itself. */
	if (link == -EACCES && thread != current->thread.guest)
		link = hosted_host->proxy_open(current->thread.guest);
	return link;
}

long hosted_names_open(struct sock *sk, bool datagrams)
{
	unsigned long thread = thread_for(sk);
	long link = hosted_host->names_open(thread, datagrams);

	/* It may have ended meanwhile. One that asks too much is answered for itself. */
	if (link == -EACCES && thread != current->thread.guest)
		link = hosted_host->names_open(current->thread.guest, datagrams);
	return link;
}

/*
 * Who was to answer is gone. The program hears it at once, as of a server that is not there: a
 * socket connected to it, which is the one that UDP tells.
 */
static void nobody_answers(struct sock *sk)
{
	if (sock_flag(sk, SOCK_DEAD) || READ_ONCE(sk->sk_state) != TCP_ESTABLISHED)
		return;
	WRITE_ONCE(sk->sk_err, ECONNREFUSED);
	sk_error_report(sk);
}

/* Takes what came of the answer. Whether nothing more is to come. */
static bool take_answer(struct question *it)
{
	const size_t head = sizeof(it->length);
	unsigned long came;
	const void *from;
	size_t whole;

	for (;;) {
		whole = head + (it->answer ? get_unaligned_be16(it->length) : 0);
		if (it->answer && it->got == whole) {
			it->whole = true;
			return true;
		}
		from = hosted_host->link_waiting(it->link, &came);
		/* Asked together: what comes before the end is not missed. */
		if (!came) {
			if ((hosted_host->link_state(it->link) &
			     (HOSTED_LINK_BYTES | HOSTED_LINK_ENDED)) != HOSTED_LINK_ENDED)
				return false;
			nobody_answers(it->sk);
			return true;
		}
		came = min_t(size_t, came, whole - it->got);
		memcpy(it->got < head ? it->length + it->got : it->answer + it->got - head, from,
		       came);
		hosted_host->link_taken(it->link, came);
		it->got += came;
		if (!it->answer && it->got == head) {
			/* The host leaves it without an answer. */
			if (!get_unaligned_be16(it->length))
				return true;
			it->answer = kmalloc(get_unaligned_be16(it->length),
					     GFP_ATOMIC | __GFP_NOWARN);
			/* As a datagram is lost that there is no room for. */
			if (!it->answer)
				return true;
		}
	}
}

/* Who asked has the answer, or hears that there is none. */
static void give_answer(struct question *it)
{
	size_t length = it->whole ? get_unaligned_be16(it->length) : 0;

	if (!it->sk) {
		it->answered(it->who, it->whole ? it->answer : NULL, length);
		return;
	}
	if (it->whole && !sock_flag(it->sk, SOCK_DEAD))
		hosted_datagram_put(it->sk, &it->to, it->answer, length);
	sock_put(it->sk);
}

static void look(struct work_struct *work)
{
	struct question *it = container_of(work, struct question, work);

	if (!it->over) {
		if (!take_answer(it))
			return;
		it->over = true;
		xa_erase_irq(&questions, it->link);
		hosted_host->link_close(it->link);
		give_answer(it);
	}
	/* Nothing has it look again from here on. What already did is the last to have it. */
	if (work_pending(work))
		return;
	kfree(it->answer);
	kfree(it);
}

void hosted_names_came(unsigned long link)
{
	struct question *it;
	unsigned long flags;

	xa_lock_irqsave(&questions, flags);
	it = xa_load(&questions, link);
	if (it)
		queue_work(system_bh_wq, &it->work);
	xa_unlock_irqrestore(&questions, flags);
}

/* Asks what `from` has over `link`. The link and `it` are let go of also after an error. */
static int ask(struct question *it, long link, struct iov_iter *from, size_t size)
{
	unsigned long room;
	int error;
	u8 *bytes;

	if (link < 0) {
		kfree(it);
		return link;
	}
	INIT_WORK(&it->work, look);
	it->link = link;
	error = -EMSGSIZE;
	bytes = hosted_host->link_space(link, &room);
	if (room < sizeof(it->length) + size)
		goto close;
	error = -EFAULT;
	if (!copy_from_iter_full(bytes + sizeof(it->length), size, from))
		goto close;
	put_unaligned_be16(size, bytes);
	error = xa_err(xa_store_irq(&questions, link, it, GFP_KERNEL));
	if (error)
		goto close;
	hosted_host->link_sent(link, sizeof(it->length) + size);
	/* It may have ended before anybody heard of it. From here on it is the interrupt's. */
	hosted_names_came(link);
	return size;
close:
	hosted_host->link_sent(link, 0);
	hosted_host->link_close(link);
	kfree(it);
	return error;
}

int hosted_names_ask_for(unsigned long thread, const void *bytes, size_t size,
			 void (*answered)(void *who, const void *answer, size_t length), void *who)
{
	struct kvec piece = { .iov_base = (void *)bytes, .iov_len = size };
	struct question *it;
	struct iov_iter from;
	int asked;

	if (size > U16_MAX)
		return -EMSGSIZE;
	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return -ENOBUFS;
	it->answered = answered;
	it->who = who;
	iov_iter_kvec(&from, ITER_SOURCE, &piece, 1, size);
	asked = ask(it, hosted_host->names_open(thread, true), &from, size);
	return asked < 0 ? asked : 0;
}

int hosted_names_ask(struct sock *sk, struct msghdr *msg, size_t size,
		     const struct hosted_address *to)
{
	struct question *it;
	int error;

	if (size > U16_MAX)
		return -EMSGSIZE;
	/* The answer comes to the socket's port. */
	error = inet_send_prepare(sk);
	if (error)
		return error;
	error = hosted_packet_sends(sk, to, size);
	if (error)
		return error;
	it = kzalloc(sizeof(*it), GFP_KERNEL);
	if (!it)
		return -ENOBUFS;
	it->to = *to;
	it->sk = sk;
	sock_hold(sk);
	error = ask(it, hosted_names_open(sk, true), &msg->msg_iter, size);
	if (error < 0)
		sock_put(sk);
	return error;
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Connections between a program of the guest and one of the host (asm/hosted_link.h).
 *
 * The bytes that wait in either direction are with the host, which is this very process: it
 * says where they are, and they are copied once between there and the program. No packet is
 * made of them and no thread of the kernel carries them. The host keeps at most so many, so a
 * side that does not read holds up only the one that writes to it.
 *
 * The host interrupts when there is something to look at. Whoever sleeps on the socket looks
 * again then, and asks the host what state the connection is in.
 */

#include <linux/file.h>
#include <linux/in6.h>
#include <linux/init.h>
#include <linux/miscdevice.h>
#include <linux/net.h>
#include <linux/security.h>
#include <linux/signal.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/uio.h>
#include <linux/xarray.h>
#include <net/sock.h>

#include <asm/host.h>
#include <asm/hosted_link.h>

#include "link.h"
#include "names.h"
#include "packet.h"

struct link_sock {
	struct sock sk;		/* the first field, as the networking code has it */
	unsigned long link;	/* the host's number for it */
};

/*
 * The sockets by the host's numbers. The interrupt holds its lock while it looks at one, so a
 * socket that is out is not looked at any more.
 */
static DEFINE_XARRAY_FLAGS(links, XA_FLAGS_LOCK_IRQ);

static struct proto link_proto = {
	.name		= "HOST",
	.owner		= THIS_MODULE,
	.obj_size	= sizeof(struct link_sock),
};

static unsigned long link_of(struct sock *sk)
{
	return container_of(sk, struct link_sock, sk)->link;
}

/* Whether the connection is in one of `states` now (HOSTED_LINK_*). */
static bool link_is(unsigned long link, unsigned long states)
{
	return hosted_host->link_state(link) & states;
}

int hosted_link_join(struct sock *sk, unsigned long link)
{
	return xa_err(xa_store_irq(&links, link, sk, GFP_KERNEL));
}

void hosted_link_leave(unsigned long link)
{
	xa_erase_irq(&links, link);
}

struct sock *hosted_link_after(unsigned long *link)
{
	struct sock *sk;

	xa_lock_irq(&links);
	do {
		sk = xa_find_after(&links, link, ULONG_MAX, XA_PRESENT);
	} while (sk && (sk->sk_protocol != IPPROTO_TCP || sk->sk_family == PF_UNSPEC));
	if (sk)
		sock_hold(sk);
	xa_unlock_irq(&links);
	return sk;
}

/*
 * The host says once why a connection ended. Under the lock, so that whoever sees the end sees
 * the reason too, and does not look while another has it and has not noted it yet.
 */
static void link_learn(struct sock *sk, unsigned long link)
{
	long error = hosted_host->link_error(link);

	if (error)
		WRITE_ONCE(sk->sk_err, error);
}

int hosted_link_error(struct sock *sk, unsigned long link)
{
	unsigned long flags;

	xa_lock_irqsave(&links, flags);
	link_learn(sk, link);
	xa_unlock_irqrestore(&links, flags);
	return sock_error(sk);
}

/* Wakes who waits to read or to write, whatever else the socket has waiting. */
static void link_wake(struct sock *sk)
{
	struct socket_wq *wq;

	rcu_read_lock();
	wq = rcu_dereference(sk->sk_wq);
	if (skwq_has_sleeper(wq))
		wake_up_interruptible_poll(&wq->wait, EPOLLIN | EPOLLRDNORM | EPOLLOUT |
						      EPOLLWRNORM | EPOLLWRBAND);
	sk_wake_async_rcu(sk, SOCK_WAKE_WAITD, POLL_IN);
	sk_wake_async_rcu(sk, SOCK_WAKE_SPACE, POLL_OUT);
	rcu_read_unlock();
}

void hosted_link_interrupt(void)
{
	unsigned long numbers[16], count, i;
	struct sock *sk;

	do {
		count = hosted_host->link_news(numbers, ARRAY_SIZE(numbers));
		for (i = 0; i < count; i++) {
			xa_lock(&links);
			sk = xa_load(&links, numbers[i]);
			if (sk) {
				if (sk->sk_family == PF_UNSPEC)
					link_learn(sk, numbers[i]);
				else if (sk->sk_protocol == IPPROTO_UDP)
					hosted_datagrams_came(sk);
				else if (sk->sk_protocol == IPPROTO_ICMP ||
					 sk->sk_protocol == IPPROTO_ICMPV6)
					hosted_echoes_came(sk);
				else
					link_learn(sk, numbers[i]);
				link_wake(sk);
				if (link_is(numbers[i], HOSTED_LINK_ENDED | HOSTED_LINK_BROKEN))
					sk->sk_state_change(sk);
			}
			xa_unlock(&links);
			if (!sk)
				hosted_names_came(numbers[i]);
		}
	} while (count == ARRAY_SIZE(numbers));
}

int hosted_link_wait(struct sock *sk, unsigned long link, long *timeo, unsigned long states,
		     int shut)
{
	DEFINE_WAIT_FUNC(wait, woken_wake_function);
	int error = 0;

	add_wait_queue(sk_sleep(sk), &wait);
	while (!link_is(link, states) && !(sk->sk_shutdown & shut)) {
		if (!*timeo) {
			error = -EAGAIN;
			break;
		}
		if (signal_pending(current)) {
			error = sock_intr_errno(*timeo);
			break;
		}
		sk_wait_event(sk, timeo, link_is(link, states) || (sk->sk_shutdown & shut),
			      &wait);
	}
	remove_wait_queue(sk_sleep(sk), &wait);
	return error;
}

int hosted_link_send(struct sock *sk, unsigned long link, struct msghdr *msg)
{
	unsigned long room;
	size_t copied, done = 0;
	int error = 0;
	long timeo;
	void *to;

	if (msg->msg_flags & MSG_OOB)
		return -EOPNOTSUPP;
	lock_sock(sk);
	timeo = sock_sndtimeo(sk, msg->msg_flags & MSG_DONTWAIT);
	while (msg_data_left(msg)) {
		if ((sk->sk_shutdown & SEND_SHUTDOWN) || link_is(link, HOSTED_LINK_BROKEN)) {
			error = hosted_link_error(sk, link) ?: -EPIPE;
			break;
		}
		to = hosted_host->link_space(link, &room);
		if (!room) {
			error = hosted_link_wait(sk, link, &timeo,
					  HOSTED_LINK_SPACE | HOSTED_LINK_BROKEN, SEND_SHUTDOWN);
			if (error)
				break;
			continue;
		}
		room = min_t(size_t, room, msg_data_left(msg));
		error = hosted_packet_sends(sk, NULL, room);
		if (error) {
			hosted_host->link_sent(link, 0);
			break;
		}
		copied = copy_from_iter(to, room, &msg->msg_iter);
		hosted_host->link_sent(link, copied);
		done += copied;
		if (copied < room) {
			error = -EFAULT;
			break;
		}
	}
	release_sock(sk);
	if (done)
		return done;
	if (error == -EPIPE && !(msg->msg_flags & MSG_NOSIGNAL))
		send_sig(SIGPIPE, current, 0);
	return error;
}

int hosted_link_receive(struct sock *sk, unsigned long link, struct msghdr *msg, size_t size,
			int flags)
{
	unsigned long length;
	size_t least, copied, done = 0;
	const void *from;
	int error = 0;
	long timeo;

	if (flags & (MSG_OOB | MSG_ERRQUEUE))
		return -EOPNOTSUPP;
	lock_sock(sk);
	timeo = sock_rcvtimeo(sk, flags & MSG_DONTWAIT);
	least = sock_rcvlowat(sk, flags & MSG_WAITALL, size);
	while (done < size && !(sk->sk_shutdown & RCV_SHUTDOWN)) {
		from = hosted_host->link_waiting(link, &length);
		if (length) {
			length = min_t(size_t, length, size - done);
			/* What may not come waits with the host. */
			if (!(flags & MSG_PEEK)) {
				error = hosted_packet_comes(sk, NULL, length);
				if (error)
					break;
			}
			/* Asked for, bytes are dropped instead of copied, as TCP does. */
			copied = flags & MSG_TRUNC ? length :
						     copy_to_iter(from, length, &msg->msg_iter);
			done += copied;
			if (copied < length)
				error = -EFAULT;
			if (flags & MSG_PEEK)
				break;
			hosted_host->link_taken(link, copied);
			if (error)
				break;
			continue;
		}
		if (done >= least)
			break;
		/* Asked together: what comes before the end is not missed. */
		if ((hosted_host->link_state(link) &
		     (HOSTED_LINK_BYTES | HOSTED_LINK_ENDED)) == HOSTED_LINK_ENDED) {
			if (!done)
				error = hosted_link_error(sk, link);
			break;
		}
		error = hosted_link_wait(sk, link, &timeo, HOSTED_LINK_BYTES | HOSTED_LINK_ENDED,
				  RCV_SHUTDOWN);
		if (error)
			break;
	}
	/* Somebody else may have ended the connection meanwhile. */
	if (!done && !error)
		error = sock_error(sk);
	release_sock(sk);
	return done ? done : error;
}

/* The caller said first that it waits for the socket. */
__poll_t hosted_link_poll(struct sock *sk, unsigned long link)
{
	unsigned long state = hosted_host->link_state(link), flags;
	__poll_t mask = 0;
	int shut;

	if (!(state & (HOSTED_LINK_MADE | HOSTED_LINK_ENDED)))
		return 0;
	if (state & HOSTED_LINK_BROKEN) {
		xa_lock_irqsave(&links, flags);
		link_learn(sk, link);
		xa_unlock_irqrestore(&links, flags);
	}
	shut = READ_ONCE(sk->sk_shutdown);
	/* The other side's end is an end of receiving. */
	if (state & HOSTED_LINK_ENDED)
		shut |= RCV_SHUTDOWN;
	if (state & HOSTED_LINK_BYTES)
		mask |= EPOLLIN | EPOLLRDNORM;
	if (shut & RCV_SHUTDOWN)
		mask |= EPOLLIN | EPOLLRDNORM | EPOLLRDHUP;
	if ((state & (HOSTED_LINK_SPACE | HOSTED_LINK_BROKEN)) || (shut & SEND_SHUTDOWN))
		mask |= EPOLLOUT | EPOLLWRNORM | EPOLLWRBAND;
	if ((state & HOSTED_LINK_BROKEN) || shut == SHUTDOWN_MASK)
		mask |= EPOLLHUP;
	if (READ_ONCE(sk->sk_err))
		mask |= EPOLLERR;
	return mask;
}

static int link_sendmsg(struct socket *sock, struct msghdr *msg, size_t size)
{
	return hosted_link_send(sock->sk, link_of(sock->sk), msg);
}

static int link_recvmsg(struct socket *sock, struct msghdr *msg, size_t size, int flags)
{
	if (flags & MSG_TRUNC)
		return -EOPNOTSUPP;
	return hosted_link_receive(sock->sk, link_of(sock->sk), msg, size, flags);
}

static __poll_t link_poll(struct file *file, struct socket *sock, poll_table *wait)
{
	sock_poll_wait(file, sock, wait);
	return hosted_link_poll(sock->sk, link_of(sock->sk));
}

/*
 * The host's program sees one end, that of both directions: it comes when this side neither
 * sends nor receives any more, after what was sent.
 */
static int link_shutdown(struct socket *sock, int how)
{
	struct sock *sk = sock->sk;

	if (how < SHUT_RD || how > SHUT_RDWR)
		return -EINVAL;
	lock_sock(sk);
	WRITE_ONCE(sk->sk_shutdown, sk->sk_shutdown | (how + 1));
	if (sk->sk_shutdown == SHUTDOWN_MASK)
		hosted_host->link_end(link_of(sk));
	sk->sk_state_change(sk);
	release_sock(sk);
	return 0;
}

static int link_release(struct socket *sock)
{
	struct sock *sk = sock->sk;

	if (!sk)
		return 0;
	if (link_of(sk)) {
		hosted_link_leave(link_of(sk));
		hosted_host->link_close(link_of(sk));
	}
	lock_sock(sk);
	sock_orphan(sk);
	sock->sk = NULL;
	release_sock(sk);
	sock_put(sk);
	return 0;
}

static const struct proto_ops link_ops = {
	.family		= PF_UNSPEC,
	.owner		= THIS_MODULE,
	.release	= link_release,
	.bind		= sock_no_bind,
	.connect	= sock_no_connect,
	.socketpair	= sock_no_socketpair,
	.accept		= sock_no_accept,
	.getname	= sock_no_getname,
	.poll		= link_poll,
	.ioctl		= sock_no_ioctl,
	.listen		= sock_no_listen,
	.shutdown	= link_shutdown,
	.sendmsg	= link_sendmsg,
	.recvmsg	= link_recvmsg,
	.mmap		= sock_no_mmap,
};

/* A socket to the host's program `name`, that the program answered. */
static int link_connect(const char *name, struct socket **made)
{
	struct socket *sock;
	struct sock *sk;
	long link, timeo = MAX_SCHEDULE_TIMEOUT;
	int error;

	/*
	 * To a security policy this is what it is to the program: a stream socket to another
	 * program of this computer. Who may have one is said of the device.
	 */
	error = security_socket_create(PF_UNIX, SOCK_STREAM, 0, 0);
	if (error)
		return error;
	sock = sock_alloc();
	if (!sock)
		return -ENFILE;
	sock->type = SOCK_STREAM;
	sock->ops = &link_ops;
	error = -ENOMEM;
	sk = sk_alloc(current->nsproxy->net_ns, PF_UNSPEC, GFP_KERNEL, &link_proto, 0);
	if (!sk)
		goto fail;
	sock_init_data(sock, sk);
	error = security_socket_post_create(sock, PF_UNIX, SOCK_STREAM, 0, 0);
	if (error)
		goto fail;
	link = hosted_host->link_open(name, strlen(name));
	if (link < 0) {
		error = link;
		goto fail;
	}
	container_of(sk, struct link_sock, sk)->link = link;
	error = hosted_link_join(sk, link);
	if (error)
		goto fail;
	sock->state = SS_CONNECTED;
	lock_sock(sk);
	error = hosted_link_wait(sk, link, &timeo, HOSTED_LINK_MADE | HOSTED_LINK_ENDED, 0);
	if (!error && !link_is(link, HOSTED_LINK_MADE))
		error = -ECONNREFUSED;
	release_sock(sk);
	if (error)
		goto fail;
	*made = sock;
	return 0;
fail:
	sock_release(sock);
	return error;
}

/* A program of the host, as the device that leads to it. */
struct link_device {
	struct miscdevice misc;
	char path[];		/* "host-" and what the guest calls the program */
};

#define LINK_PREFIX	"host-"
#define LINK_NAME_MOST	64

static long link_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	struct link_device *device = container_of(file->private_data, struct link_device, misc);
	struct socket *sock;
	struct file *made;
	int fd, error;

	if (command != HOSTED_LINK_CONNECT)
		return -ENOTTY;
	error = link_connect(device->path + strlen(LINK_PREFIX), &sock);
	if (error)
		return error;
	fd = get_unused_fd_flags(O_CLOEXEC);
	if (fd < 0) {
		sock_release(sock);
		return fd;
	}
	/* It lets go of the socket itself when it fails. */
	made = sock_alloc_file(sock, 0, NULL);
	if (IS_ERR(made)) {
		put_unused_fd(fd);
		return PTR_ERR(made);
	}
	fd_install(fd, made);
	return fd;
}

static const struct file_operations link_file_ops = {
	.owner		= THIS_MODULE,
	.open		= nonseekable_open,
	.unlocked_ioctl	= link_ioctl,
};

static int __init link_init(void)
{
	struct link_device *device;
	char name[LINK_NAME_MOST];
	unsigned long index, length;
	int error;

	for (index = 0; (length = hosted_host->link_name(index, name, sizeof(name))); index++) {
		device = kzalloc(struct_size(device, path, strlen(LINK_PREFIX) + length + 1),
				 GFP_KERNEL);
		if (!device)
			return -ENOMEM;
		memcpy(device->path, LINK_PREFIX, strlen(LINK_PREFIX));
		memcpy(device->path + strlen(LINK_PREFIX), name, length);
		device->misc.minor = MISC_DYNAMIC_MINOR;
		device->misc.name = device->path;
		device->misc.fops = &link_file_ops;
		device->misc.mode = 0600;
		error = misc_register(&device->misc);
		if (error) {
			kfree(device);
			return error;
		}
	}
	return 0;
}
device_initcall(link_init);

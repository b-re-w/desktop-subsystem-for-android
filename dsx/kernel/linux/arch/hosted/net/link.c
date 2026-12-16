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

struct link_sock {
	struct sock sk;		/* the first field, as the networking code has it */
	unsigned long link;	/* the host's number for it */
};

/* The sockets by the host's numbers, for the interrupt. A socket is freed after it is out. */
static DEFINE_XARRAY(links);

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
static bool link_is(struct sock *sk, unsigned long states)
{
	return hosted_host->link_state(link_of(sk)) & states;
}

void hosted_link_interrupt(void)
{
	unsigned long numbers[16], count, i;
	struct sock *sk;

	do {
		count = hosted_host->link_news(numbers, ARRAY_SIZE(numbers));
		for (i = 0; i < count; i++) {
			rcu_read_lock();
			sk = xa_load(&links, numbers[i]);
			if (sk) {
				sk->sk_data_ready(sk);
				sk->sk_write_space(sk);
				if (link_is(sk, HOSTED_LINK_ENDED | HOSTED_LINK_BROKEN))
					sk->sk_state_change(sk);
			}
			rcu_read_unlock();
		}
	} while (count == ARRAY_SIZE(numbers));
}

/*
 * Sleeps until the connection is in one of `states` or this side was shut down in one of the
 * ways `shut`. Called with the socket locked, which is let go meanwhile. An error when
 * `*timeo` is over or a signal came.
 */
static int link_wait(struct sock *sk, long *timeo, unsigned long states, int shut)
{
	DEFINE_WAIT_FUNC(wait, woken_wake_function);
	int error = 0;

	add_wait_queue(sk_sleep(sk), &wait);
	while (!link_is(sk, states) && !(sk->sk_shutdown & shut)) {
		if (!*timeo) {
			error = -EAGAIN;
			break;
		}
		if (signal_pending(current)) {
			error = sock_intr_errno(*timeo);
			break;
		}
		sk_wait_event(sk, timeo, link_is(sk, states) || (sk->sk_shutdown & shut), &wait);
	}
	remove_wait_queue(sk_sleep(sk), &wait);
	return error;
}

static int link_sendmsg(struct socket *sock, struct msghdr *msg, size_t size)
{
	struct sock *sk = sock->sk;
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
		if ((sk->sk_shutdown & SEND_SHUTDOWN) || link_is(sk, HOSTED_LINK_BROKEN)) {
			error = -EPIPE;
			break;
		}
		to = hosted_host->link_space(link_of(sk), &room);
		if (!room) {
			error = link_wait(sk, &timeo, HOSTED_LINK_SPACE | HOSTED_LINK_BROKEN,
					  SEND_SHUTDOWN);
			if (error)
				break;
			continue;
		}
		room = min_t(size_t, room, msg_data_left(msg));
		copied = copy_from_iter(to, room, &msg->msg_iter);
		if (copied)
			hosted_host->link_sent(link_of(sk), copied);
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

static int link_recvmsg(struct socket *sock, struct msghdr *msg, size_t size, int flags)
{
	struct sock *sk = sock->sk;
	unsigned long length;
	size_t least, copied, done = 0;
	const void *from;
	int error = 0;
	long timeo;

	if (flags & (MSG_OOB | MSG_TRUNC | MSG_ERRQUEUE))
		return -EOPNOTSUPP;
	lock_sock(sk);
	timeo = sock_rcvtimeo(sk, flags & MSG_DONTWAIT);
	least = sock_rcvlowat(sk, flags & MSG_WAITALL, size);
	while (done < size && !(sk->sk_shutdown & RCV_SHUTDOWN)) {
		from = hosted_host->link_waiting(link_of(sk), &length);
		if (length) {
			length = min_t(size_t, length, size - done);
			copied = copy_to_iter(from, length, &msg->msg_iter);
			done += copied;
			if (copied < length)
				error = -EFAULT;
			if (flags & MSG_PEEK)
				break;
			hosted_host->link_taken(link_of(sk), copied);
			if (error)
				break;
			continue;
		}
		if (done >= least)
			break;
		/* Asked together: what comes before the end is not missed. */
		if ((hosted_host->link_state(link_of(sk)) &
		     (HOSTED_LINK_BYTES | HOSTED_LINK_ENDED)) == HOSTED_LINK_ENDED)
			break;
		error = link_wait(sk, &timeo, HOSTED_LINK_BYTES | HOSTED_LINK_ENDED, RCV_SHUTDOWN);
		if (error)
			break;
	}
	release_sock(sk);
	return done ? done : error;
}

static __poll_t link_poll(struct file *file, struct socket *sock, poll_table *wait)
{
	struct sock *sk = sock->sk;
	unsigned long state;
	__poll_t mask = 0;
	int shut;

	sock_poll_wait(file, sock, wait);
	state = hosted_host->link_state(link_of(sk));
	shut = READ_ONCE(sk->sk_shutdown);
	if (state & HOSTED_LINK_BYTES)
		mask |= EPOLLIN | EPOLLRDNORM;
	if ((state & HOSTED_LINK_ENDED) || (shut & RCV_SHUTDOWN))
		mask |= EPOLLIN | EPOLLRDNORM | EPOLLRDHUP;
	if ((state & (HOSTED_LINK_SPACE | HOSTED_LINK_BROKEN)) || (shut & SEND_SHUTDOWN))
		mask |= EPOLLOUT | EPOLLWRNORM | EPOLLWRBAND;
	if ((state & HOSTED_LINK_BROKEN) || shut == SHUTDOWN_MASK)
		mask |= EPOLLHUP;
	return mask;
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
		xa_erase(&links, link_of(sk));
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
	/* The interrupt may have found it just before it is taken out. */
	sock_set_flag(sk, SOCK_RCU_FREE);
	error = security_socket_post_create(sock, PF_UNIX, SOCK_STREAM, 0, 0);
	if (error)
		goto fail;
	link = hosted_host->link_open(name, strlen(name));
	if (link < 0) {
		error = link;
		goto fail;
	}
	container_of(sk, struct link_sock, sk)->link = link;
	error = xa_err(xa_store(&links, link, sk, GFP_KERNEL));
	if (error)
		goto fail;
	sock->state = SS_CONNECTED;
	lock_sock(sk);
	error = link_wait(sk, &timeo, HOSTED_LINK_MADE | HOSTED_LINK_ENDED, 0);
	if (!error && !link_is(sk, HOSTED_LINK_MADE))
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

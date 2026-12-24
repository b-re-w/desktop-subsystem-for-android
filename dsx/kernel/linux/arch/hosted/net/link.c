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
 *
 * A program of the host that runs in this process can also share memory with the program of the
 * guest (link_mmap): what is too large to send goes there, and neither the kernel nor a stream
 * copies it. One that runs elsewhere can have pages of the guest's program itself (link_lend).
 */

#include <linux/file.h>
#include <linux/in6.h>
#include <linux/init.h>
#include <linux/log2.h>
#include <linux/miscdevice.h>
#include <linux/mm.h>
#include <linux/net.h>
#include <linux/poll.h>
#include <linux/security.h>
#include <linux/signal.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/uio.h>
#include <linux/wait.h>
#include <linux/workqueue.h>
#include <linux/xarray.h>
#include <net/sock.h>

#include <asm/host.h>
#include <asm/hosted_link.h>
#include <asm/pass.h>

#include "link.h"
#include "names.h"
#include "packet.h"

struct link_sock {
	struct sock sk;		/* the first field, as the networking code has it */
	unsigned long link;	/* the host's number for it */
	unsigned long mapped;	/* bit 0: the memory shared with the host is made */
};

/*
 * Memory a connection shares with the host: pieces of HOSTED_SHARE_PIECE bytes, which the host
 * maps side by side and the program of the guest maps through the socket. Each page has a hold
 * for the host and one for each mapping of it, so it is free once both have let go.
 */
struct link_shared {
	unsigned long count;		/* pieces */
	struct page *pieces[];
};

#define SHARE_ORDER	(ilog2(HOSTED_SHARE_PIECE) - PAGE_SHIFT)
#define SHARE_PAGES	(1UL << SHARE_ORDER)

/* Lets go of the hold for the host. In an interrupt too. */
static void shared_free(struct link_shared *shared)
{
	unsigned long piece, page;

	for (piece = 0; piece < shared->count; piece++)
		for (page = 0; page < SHARE_PAGES; page++)
			put_page(shared->pieces[piece] + page);
	kvfree(shared);
}

/*
 * Pages of a program that a program of the host has as well, pinned until it lets go of them. The
 * host knows them by the address of this with LENT set, which the address of shared memory never
 * has.
 */
struct link_lent {
	struct work_struct over;
	unsigned long count;
	bool dirty;		/* the program of the host may have written them */
	struct page *pages[];
};

#define LENT	1UL

/* Lets the pages go. It takes their locks, so never in an interrupt. */
static void lent_free(struct link_lent *lent)
{
	unpin_user_pages_dirty_lock(lent->pages, lent->count, lent->dirty);
	kvfree(lent);
}

static void lent_over(struct work_struct *work)
{
	lent_free(container_of(work, struct link_lent, over));
}

/* The host let go of what it knows by `cookie`. In an interrupt. */
static void let_go(unsigned long cookie)
{
	if (cookie & LENT)
		schedule_work(&((struct link_lent *)(cookie & ~LENT))->over);
	else
		shared_free((struct link_shared *)cookie);
}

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

static void link_devices_changed(unsigned long changed);

void hosted_link_interrupt(void)
{
	unsigned long numbers[16], count, i;
	struct sock *sk;

	/* Programs that went away or are there again. */
	link_devices_changed(hosted_host->link_presence_news());

	/* What the host let go of. */
	do {
		count = hosted_host->link_shares_gone(numbers, ARRAY_SIZE(numbers));
		for (i = 0; i < count; i++)
			let_go(numbers[i]);
	} while (count == ARRAY_SIZE(numbers));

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

/*
 * Makes the memory the connection shares with the host, and maps it (asm/hosted_link.h). The
 * pieces are the host's once it has them: they are freed when it says it let go, however this
 * goes on. The socket's lock is not taken, since one who holds it may wait for this mapping.
 */
static int link_mmap(struct file *file, struct socket *sock, struct vm_area_struct *vma)
{
	struct link_sock *link = container_of(sock->sk, struct link_sock, sk);
	unsigned long length = vma->vm_end - vma->vm_start;
	unsigned long count = DIV_ROUND_UP(length, HOSTED_SHARE_PIECE);
	unsigned long piece, page, pages = length >> PAGE_SHIFT;
	struct link_shared *shared;
	struct page **each;
	unsigned long *at;
	long error;

	if (vma->vm_pgoff || !length || length > HOSTED_LINK_SHARED_MOST ||
	    !(vma->vm_flags & VM_SHARED))
		return -EINVAL;
	if (test_and_set_bit(0, &link->mapped))
		return -EBUSY;
	error = -ENOMEM;
	shared = kvzalloc(struct_size(shared, pieces, count), GFP_KERNEL);
	at = kvmalloc_array(count, sizeof(*at), GFP_KERNEL);
	if (!shared || !at)
		goto fail;
	for (piece = 0; piece < count; piece++) {
		struct page *first = alloc_pages(GFP_KERNEL | __GFP_ZERO, SHARE_ORDER);

		if (!first)
			goto fail;
		/* Each page held on its own, as a mapping holds them. */
		split_page(first, SHARE_ORDER);
		shared->pieces[piece] = first;
		shared->count = piece + 1;
		at[piece] = page_to_phys(first);
	}
	error = hosted_host->link_share(link->link, at, count, (unsigned long)shared);
	kvfree(at);
	at = NULL;
	if (error) {
		/* -EOPNOTSUPP: nobody here would read it. */
		if (error == -EOPNOTSUPP)
			error = -ENODEV;
		goto fail;
	}
	vm_flags_set(vma, VM_DONTCOPY | VM_DONTEXPAND | VM_DONTDUMP);
	each = kvmalloc_array(pages, sizeof(*each), GFP_KERNEL);
	if (!each)
		return -ENOMEM;
	for (page = 0; page < pages; page++)
		each[page] = shared->pieces[page / SHARE_PAGES] + page % SHARE_PAGES;
	error = vm_insert_pages(vma, vma->vm_start, each, &pages);
	kvfree(each);
	return error;
fail:
	kvfree(at);
	if (shared)
		shared_free(shared);
	clear_bit(0, &link->mapped);
	return error;
}

/*
 * Gives the program of the host a buffer of the GPU with what it is told of it (asm/hosted_link.h).
 * Both go in one piece after what was sent before, so the wait here is for all of that to be on
 * its way: the host interrupts then, as it does when there is room to send.
 */
static int link_give(struct sock *sk, unsigned long link, const struct hosted_link_gift __user *user)
{
	DEFINE_WAIT_FUNC(wait, woken_wake_function);
	struct hosted_link_gift gift;
	unsigned long object;
	struct file *file;
	long timeo, error;

	if (copy_from_user(&gift, user, sizeof(gift)))
		return -EFAULT;
	if (!gift.length || gift.length > sizeof(gift.bytes))
		return -EINVAL;
	file = hosted_device_file(gift.fd, &object);
	if (!file)
		return -EBADF;
	error = hosted_packet_sends(sk, NULL, gift.length);
	if (error)
		goto out;
	lock_sock(sk);
	timeo = sock_sndtimeo(sk, sk->sk_socket->file->f_flags & O_NONBLOCK);
	add_wait_queue(sk_sleep(sk), &wait);
	for (;;) {
		if (sk->sk_shutdown & SEND_SHUTDOWN) {
			error = -EPIPE;
			break;
		}
		error = hosted_host->link_give(link, object, gift.bytes, gift.length);
		if (error != -EAGAIN || !timeo)
			break;
		if (signal_pending(current)) {
			error = sock_intr_errno(timeo);
			break;
		}
		release_sock(sk);
		timeo = wait_woken(&wait, TASK_INTERRUPTIBLE, timeo);
		lock_sock(sk);
	}
	remove_wait_queue(sk_sleep(sk), &wait);
	release_sock(sk);
out:
	/* The host has its own hold on the buffer by now. */
	fput(file);
	return error;
}

/*
 * Has the program of the host use pages of the caller's where they are (asm/hosted_link.h). They
 * are pinned for as long as it does, which brings those that are in the memory of the caller's
 * host process into the kernel's, the memory the host can hand to another process; they go back
 * after the last pin (mm/own.c). The socket's lock is not taken: nothing of the socket changes.
 */
static int link_lend(struct link_sock *link, const struct hosted_link_loan __user *user)
{
	unsigned long count, done = 0, page, *at;
	struct hosted_link_loan loan;
	struct link_lent *lent;
	unsigned int flags;
	long error;

	if (copy_from_user(&loan, user, sizeof(loan)))
		return -EFAULT;
	if (!loan.length || !PAGE_ALIGNED(loan.address | loan.length) ||
	    loan.address + loan.length < loan.address || (loan.flags & ~HOSTED_LINK_LEND_READ))
		return -EINVAL;
	count = loan.length >> PAGE_SHIFT;
	/* More than there is of memory cannot be pinned, and is not asked room for. */
	if (count > totalram_pages())
		return -ENOMEM;
	lent = kvzalloc(struct_size(lent, pages, count), GFP_KERNEL_ACCOUNT);
	at = kvmalloc_array(count, sizeof(*at), GFP_KERNEL);
	error = -ENOMEM;
	if (!lent || !at)
		goto fail;
	INIT_WORK(&lent->over, lent_over);
	lent->dirty = !(loan.flags & HOSTED_LINK_LEND_READ);
	flags = FOLL_LONGTERM | (lent->dirty ? FOLL_WRITE : 0);
	while (done < count) {
		int more = pin_user_pages_fast(loan.address + (done << PAGE_SHIFT),
					       min_t(unsigned long, count - done, SZ_64K), flags,
					       lent->pages + done);

		if (more <= 0) {
			error = more ?: -EFAULT;
			goto fail;
		}
		done += more;
		lent->count = done;
		if (fatal_signal_pending(current)) {
			error = -EINTR;
			goto fail;
		}
		cond_resched();
	}
	for (page = 0; page < count; page++) {
		hosted_page_here(page_address(lent->pages[page]));
		at[page] = page_to_phys(lent->pages[page]);
	}
	error = hosted_host->link_lend(link->link, loan.address, at, count,
				       (const unsigned long *)loan.key,
				       (unsigned long)lent | LENT);
	if (error)
		goto fail;
	kvfree(at);
	return 0;
fail:
	kvfree(at);
	if (lent)
		lent_free(lent);
	return error;
}

static int link_socket_ioctl(struct socket *sock, unsigned int command, unsigned long argument)
{
	struct link_sock *link = container_of(sock->sk, struct link_sock, sk);

	switch (command) {
	case HOSTED_LINK_GIVE:
		return link_give(sock->sk, link->link,
				 (const struct hosted_link_gift __user *)argument);
	case HOSTED_LINK_LEND:
		return link_lend(link, (const struct hosted_link_loan __user *)argument);
	default:
		return -ENOIOCTLCMD;
	}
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
	.ioctl		= link_socket_ioctl,
	.listen		= sock_no_listen,
	.shutdown	= link_shutdown,
	.sendmsg	= link_sendmsg,
	.recvmsg	= link_recvmsg,
	.mmap		= link_mmap,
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

/*
 * A program of the host, as the device that leads to it.
 *
 * Polled, the device says whether the program is there to connect to: EPOLLIN while the host
 * takes it as listening. Once the program went away after the device was opened, by a
 * connection that it ended or did not take, or by starting again, the file says EPOLLHUP from
 * then on, as a terminal that was hung up does: who waits for the program to come back opens
 * the device again and waits for EPOLLIN. Nobody looks on a timer: the host says when a program
 * changes (link_presence_news), and the device's waiters are woken then.
 */
struct link_device {
	struct miscdevice misc;
	unsigned long index;	/* the program's place, as link_name counts */
	wait_queue_head_t wait;	/* who polls the device */
	char path[];		/* "host-" and what the guest calls the program */
};

/* One opening of the device: how often its program had gone away by then. */
struct link_file {
	struct link_device *device;
	unsigned long gone;
};

#define LINK_PREFIX	"host-"
#define LINK_NAME_MOST	64
/* The bits of link_presence_news(), one for each device by its place; the last for the rest. */
#define LINK_DEVICES_TOLD	BITS_PER_LONG

/* The devices by their places. Each is set once, and none goes. */
static struct link_device *link_devices[LINK_NAME_MOST * 4];

static void link_devices_changed(unsigned long changed)
{
	struct link_device *device;
	unsigned long index;

	for (index = 0; changed && index < ARRAY_SIZE(link_devices); index++) {
		if (!(changed & BIT(min_t(unsigned long, index, LINK_DEVICES_TOLD - 1))))
			continue;
		device = smp_load_acquire(&link_devices[index]);
		if (!device)
			break;
		wake_up_interruptible_poll(&device->wait, EPOLLIN | EPOLLRDNORM | EPOLLHUP);
		if (index < LINK_DEVICES_TOLD - 1)
			changed &= ~BIT(index);
	}
}

static int link_open(struct inode *inode, struct file *file)
{
	struct link_device *device = container_of(file->private_data, struct link_device, misc);
	struct link_file *opened;

	opened = kmalloc(sizeof(*opened), GFP_KERNEL);
	if (!opened)
		return -ENOMEM;
	opened->device = device;
	opened->gone = hosted_host->link_presence(device->index) >> 1;
	file->private_data = opened;
	return nonseekable_open(inode, file);
}

static int link_file_release(struct inode *inode, struct file *file)
{
	kfree(file->private_data);
	return 0;
}

static __poll_t link_device_poll(struct file *file, poll_table *wait)
{
	struct link_file *opened = file->private_data;
	unsigned long presence;

	/* Waited on first, so a change after the host was asked wakes the waiter. */
	poll_wait(file, &opened->device->wait, wait);
	presence = hosted_host->link_presence(opened->device->index);
	if (presence >> 1 != opened->gone)
		return EPOLLHUP;
	return presence & 1 ? EPOLLIN | EPOLLRDNORM : 0;
}

static long link_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	struct link_device *device = ((struct link_file *)file->private_data)->device;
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
	.open		= link_open,
	.release	= link_file_release,
	.poll		= link_device_poll,
	.unlocked_ioctl	= link_ioctl,
};

static int __init link_init(void)
{
	struct link_device *device;
	char name[LINK_NAME_MOST];
	unsigned long index, length;
	int error;

	for (index = 0; (length = hosted_host->link_name(index, name, sizeof(name))); index++) {
		/* One whose comings and goings nobody would hear of is not made. */
		if (index >= ARRAY_SIZE(link_devices)) {
			pr_warn("hosted: only %zu programs of the host get a device\n",
				ARRAY_SIZE(link_devices));
			break;
		}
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
		device->index = index;
		init_waitqueue_head(&device->wait);
		/*
		 * The interrupt finds it from now on, before anybody can open it, so no change
		 * is missed. It stays, also when it could not be made: the interrupt may hold it.
		 */
		smp_store_release(&link_devices[index], device);
		error = misc_register(&device->misc);
		if (error)
			return error;
	}
	return 0;
}
device_initcall(link_init);

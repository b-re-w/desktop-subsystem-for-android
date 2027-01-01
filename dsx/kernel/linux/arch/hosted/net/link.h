/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_LINK_H
#define _HOSTED_NET_LINK_H

/*
 * What a stream socket does whose bytes wait with the host (link.c). `link` is the host's number
 * for the connection.
 */

#include <linux/net.h>
#include <net/flow.h>
#include <net/sock.h>

#include <asm/host.h>

/*
 * The socket hears of the connection from here on, until hosted_link_leave(). What the host says of an
 * end that was no good one is the socket's error then.
 */
int hosted_link_join(struct sock *sk, unsigned long link);
void hosted_link_leave(unsigned long link);

/*
 * The TCP socket with the next link after `*link`, which becomes it, or NULL. The caller lets go
 * of the socket with sock_put().
 */
struct sock *hosted_link_after(unsigned long *link);

/*
 * Has the host ask the processes of each socket that lacks one of the host's (sockets_wanted). It waits
 * for none of them.
 */
void hosted_links_seek(void);

/* What state TCP would have a connection of the host's in, or 0 for a socket that has none. */
int hosted_connection_state(struct sock *sk);

int hosted_link_send(struct sock *sk, unsigned long link, struct msghdr *msg);
int hosted_link_receive(struct sock *sk, unsigned long link, struct msghdr *msg, size_t size,
			int flags);
__poll_t hosted_link_poll(struct sock *sk, unsigned long link);

/*
 * Sleeps until the connection is in one of `states` or this side was shut down in one of the
 * ways `shut`. Called with the socket locked, which is let go meanwhile. An error when
 * `*timeo` is over or a signal came.
 */
int hosted_link_wait(struct sock *sk, unsigned long link, long *timeo, unsigned long states,
		     int shut);

/*
 * The address `uaddr` as the host has it, when it is for the host to reach: neither one of the
 * guest's own, nor one it has a route to or forbids, nor one that the kernel has something to say
 * about first (socket.c).
 */
bool hosted_leaves(struct sock *sk, struct sockaddr *uaddr, int length,
		   struct hosted_address *to);

/*
 * Whether no rule of the guest's own forbids a way that the guest has no route for. Without rules of its
 * own it is.
 */
bool hosted_rules_leave4(struct net *net, struct flowi4 *flow);
bool hosted_rules_leave6(struct net *net, struct flowi6 *flow);

/*
 * The address the socket is bound to, as the host is to have it. Whether others than the guest's
 * programs are to reach it there: it is bound, and not to 127.0.0.1 or the like.
 */
bool hosted_is_for_others(struct sock *sk, struct hosted_address *at);

/*
 * Whether the socket is for the guest alone at an address where the host's programs may reach it all
 * the same (hosted_host->localhost). The others of 127.0.0.0/8 stay the guest's: systemd-resolved
 * listens at some of them.
 */
bool hosted_is_at_localhost(struct sock *sk, struct hosted_address *at);

/* Says whose the program is that listens at `place` with the socket, and which program that is. */
void hosted_say_program(struct sock *sk, unsigned long place);

/* How many ports the kernel chooses before it is said that none is free with the host too. */
#define HOSTED_PORTS_TRIED	32

/* What bind() noted is as before, for a socket that has no port of the kernel's any more. */
void hosted_unbind(struct sock *sk);

/* The other side's address, and this side's as the host has it, are the socket's from here on. */
void hosted_note_peer(struct sock *sk, const struct hosted_address *to);
void hosted_note_here(struct sock *sk, unsigned long link);

/* The address the socket is connected to. */
void hosted_peer(struct sock *sk, struct hosted_address *to);

/* Something came for a UDP socket. Called in an interrupt (datagram.c). */
void hosted_datagrams_came(struct sock *sk);

/* Something came for a ping socket. Called in an interrupt (echo.c). */
void hosted_echoes_came(struct sock *sk);

/*
 * A datagram of `length` bytes from `from` comes to the UDP socket, as if a device had brought
 * it. Called with interrupts' bottom halves off.
 */
void hosted_datagram_put(struct sock *sk, const struct hosted_address *from, const void *bytes,
			 int length);

/*
 * Connections that programs of the host made to sockets of the guest (reach.c): the new ones,
 * and news of connection `link`, whether it is one of them. Called in an interrupt.
 */
#if IS_BUILTIN(CONFIG_UNIX)
void hosted_reach_interrupt(void);
bool hosted_reach_came(unsigned long link);
#else
static inline void hosted_reach_interrupt(void)
{
}

static inline bool hosted_reach_came(unsigned long link)
{
	return false;
}
#endif

/* The socket's error, negative, and none from then on. */
int hosted_link_error(struct sock *sk, unsigned long link);

/*
 * The kernel's own connections to the host's programs, for what the kernel serves the guest's
 * programs itself (graphics_memory.c).
 *
 * hosted_link_connect makes a socket to the host's program `name`, once the program answered;
 * kernel_sendmsg(), kernel_recvmsg() and sock_release() use it as any socket. hosted_link_share
 * makes `count` pieces of HOSTED_SHARE_PIECE bytes and has the host give them to that program,
 * as a mapping of a program's socket does (link_mmap); once per socket. The memory has a user for
 * the host and one for the caller, who lets go of it with hosted_link_unshare(), and is free once
 * both have: each piece is new memory of the kernel's then, while the program keeps what it took.
 * hosted_link_piece is the first of the piece's pages, which are each held on their own.
 */
struct link_shared;
int hosted_link_connect(const char *name, struct socket **made);
struct link_shared *hosted_link_share(struct socket *sock, unsigned long count);
struct page *hosted_link_piece(struct link_shared *shared, unsigned long index);
void hosted_link_unshare(struct link_shared *shared);
/*
 * Has the host commit the piece that holds `page`, a page of shared memory, if it has not: the
 * host backs a piece only once it is first touched, and the kernel says so before it touches one
 * itself. 0, or -ENOMEM when the host has no memory for it.
 */
int hosted_link_ready(struct page *page);

/* Whether `said`, what a call of the host's returned, is that it wants a socket first. */
static inline bool hosted_socket_wanted(long said)
{
	return said <= -HOSTED_SOCKET_WANTED;
}

/*
 * Has the program's process make the socket that `wanted` says, for the same call of the host's
 * made again. The process may take as long as it likes, or for ever: only this task waits, until it
 * is killed. `sk`, if any, is locked, and is let go of meanwhile: what it was may be otherwise once
 * this returns.
 */
int hosted_socket_get(struct sock *sk, long wanted);

/*
 * As hosted_socket_get(), for a call that goes on without what its process does not give: `thread`,
 * the guest thread the call is made for, is none then, and a process makes the sockets once it can.
 */
static inline int hosted_socket_try(struct sock *sk, long wanted, unsigned long *thread)
{
	int error = hosted_socket_get(sk, wanted);

	if (error == -EINTR)
		return error;
	if (error)
		*thread = 0;
	return 0;
}

/* The program of the host that backs the guest's graphics memory: the renderer. */
#define HOSTED_GRAPHICS_MEMORY_LINK	"graphics-memory"
/* The program of the host that has its serial ports (kernel/serial.c). */
#define HOSTED_SERIAL_LINK		"serial"
/* The one that has its devices on USB (kernel/usb.c). */
#define HOSTED_USB_LINK			"usb"

#endif

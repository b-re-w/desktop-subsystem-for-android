// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Which processes somebody may call: one that listens at a socket, takes connections from one that it was given, or
 * waits for datagrams at a port it chose. The host has a process that sleeps give up what it costs to keep ready, and
 * does so sooner while nobody looks at the guest. Whoever calls such a process waits until it is ready again, so the
 * host is told of it once, and leaves it as it is while the user works.
 *
 * All of these calls ask the security modules first, whatever kind the socket is of. The kernel's own sockets do not.
 * A process that only was given a socket is known with the first connection that it takes.
 */

#include <linux/in.h>
#include <linux/in6.h>
#include <linux/net.h>
#include <linux/sched.h>
#include <linux/security.h>
#include <linux/stddef.h>

#include <asm/host.h>

int __real_security_socket_listen(struct socket *sock, int backlog);
int __wrap_security_socket_listen(struct socket *sock, int backlog);
int __real_security_socket_accept(struct socket *sock, struct socket *newsock);
int __wrap_security_socket_accept(struct socket *sock, struct socket *newsock);
int __real_security_socket_bind(struct socket *sock, struct sockaddr *address, int length);
int __wrap_security_socket_bind(struct socket *sock, struct sockaddr *address, int length);

static void serves(void)
{
	struct mm_struct *mm = current->mm;

	/* Two threads at once tell it twice, which changes nothing. */
	if (!mm || !mm->context.space || READ_ONCE(mm->context.serves))
		return;
	WRITE_ONCE(mm->context.serves, true);
	hosted_host->space_serves(mm->context.space);
}

int __wrap_security_socket_listen(struct socket *sock, int backlog)
{
	int error = __real_security_socket_listen(sock, backlog);

	if (!error)
		serves();
	return error;
}

int __wrap_security_socket_accept(struct socket *sock, struct socket *newsock)
{
	int error = __real_security_socket_accept(sock, newsock);

	if (!error)
		serves();
	return error;
}

/* Whether the address names a port. The caller copied it, and it may be shorter than its kind is. */
static bool names_port(const struct sockaddr *address, int length)
{
	if (length >= (int)sizeof(struct sockaddr_in) && address->sa_family == AF_INET)
		return ((const struct sockaddr_in *)address)->sin_port != 0;
	/* Programs of old give an address of IPv6 without its scope. */
	if (length >= (int)offsetofend(struct sockaddr_in6, sin6_addr) && address->sa_family == AF_INET6)
		return ((const struct sockaddr_in6 *)address)->sin6_port != 0;
	return false;
}

int __wrap_security_socket_bind(struct socket *sock, struct sockaddr *address, int length)
{
	int error = __real_security_socket_bind(sock, address, length);

	if (!error && sock->type == SOCK_DGRAM && names_port(address, length))
		serves();
	return error;
}

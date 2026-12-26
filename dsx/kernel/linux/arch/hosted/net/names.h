/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_NET_NAMES_H
#define _HOSTED_NET_NAMES_H

/* Names that programs ask for, which the host answers (names.c). */

#include <linux/net.h>
#include <net/sock.h>

#include <asm/host.h>

/* Whether `to` is an address of the guest's own that no other computer has: 127.0.0.1, ::1. */
bool hosted_is_loopback(const struct hosted_address *to);

/* Where programs ask for names. What goes there unencrypted is such a question. */
#define HOSTED_NAMES_PORT	53

/*
 * Whether what the socket sends to `uaddr`, or to its peer with NULL, is for who answers names.
 * `leaves` is what hosted_leaves() said of it, with the address in `to`, where it is written
 * otherwise.
 */
bool hosted_asks_names(struct sock *sk, struct sockaddr *uaddr, int length, bool leaves,
		       struct hosted_address *to);

/*
 * Where programs of the guest find the host's proxy, on the guest's own address, when no program
 * of the guest's is there. The process of the program that connects finds the way to where each
 * request goes, as the host's settings have it for that destination.
 */
#define HOSTED_PROXY_PORT	3128

/* Whether a TCP connection to `uaddr`, whose address is written in `to`, is to that proxy. */
bool hosted_asks_proxy(struct sock *sk, struct sockaddr *uaddr, int length,
		       struct hosted_address *to);

/* Whether `to` is where the proxy is, as hosted_asks_proxy() found it. */
bool hosted_is_proxy(const struct hosted_address *to);

/* A connection to the proxy, as of the program the socket is for (proxy_open). */
long hosted_proxy_open(struct sock *sk);

/* A connection to who answers names, as of the program the socket is for (names_open). */
long hosted_names_open(struct sock *sk, bool datagrams);

/* Sends what `msg` has as a question to `to`, from where the answer will have come. */
int hosted_names_ask(struct sock *sk, struct msghdr *msg, size_t size,
		     const struct hosted_address *to);

/*
 * Asks the `size` bytes at `bytes` as of the guest thread `thread`, for who is no socket. `answered` is
 * called once, with bottom halves off: with the answer, or with NULL when there is none. Not when this
 * returns an error. May sleep.
 */
int hosted_names_ask_for(unsigned long thread, const void *bytes, size_t size,
			 void (*answered)(void *who, const void *answer, size_t length), void *who);

/* There is news of the connection, which may be one of a question. Called in an interrupt. */
void hosted_names_came(unsigned long link);

#endif

/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_KERNEL_PROGRAM_LINK_H
#define _HOSTED_KERNEL_PROGRAM_LINK_H

/*
 * A connection of the kernel's own to a program of the host, and the messages that go over it: a length in
 * four bytes, lowest first, and as many bytes (program_link.c). Nothing waits here for a message: what comes is
 * taken in by a work that the connection's news starts.
 */

#include <linux/types.h>
#include <linux/wait.h>
#include <linux/workqueue.h>

struct socket;

struct program_link {
	struct socket *sock;
	struct wait_queue_entry news;
	struct work_struct work;
	void (*take)(struct program_link *link, const u8 *message, u32 length);
	void (*over)(struct program_link *link);
	u8 *bytes;
	u32 room;
	u32 most;		/* the longest message there is */
	u32 have;
	bool ended;
};

/* Whether the host has a program of that name. */
bool program_link_is_there(const char *program);

/* Once, before all others. `take` is called for each message, and `over` at the connection's end. */
void program_link_init(struct program_link *link,
		       void (*take)(struct program_link *link, const u8 *message, u32 length),
		       void (*over)(struct program_link *link));

/* Connects to the program, whose messages have `most` bytes at most, and says `first` to it. */
int program_link_open(struct program_link *link, const char *program, u32 most, const u8 *first,
		      u32 length);

/* Sends one message of two parts, the other of which may be NULL. One at a time. */
int program_link_send(struct program_link *link, const void *message, u32 length, const void *more,
		      u32 more_length);

/*
 * Reads what is there of a message: 1 once it is whole, and then lies behind the four bytes of its length in
 * `bytes`; 0 when it is not, or an error. For who has not called program_link_listen() yet.
 */
int program_link_message(struct program_link *link, int flags, u32 *length);

/* Has the messages taken from now on. */
void program_link_listen(struct program_link *link);

/* No message is taken from here on. */
void program_link_leave(struct program_link *link);

void program_link_free(struct program_link *link);

#endif

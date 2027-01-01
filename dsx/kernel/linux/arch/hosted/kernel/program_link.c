// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/* A connection of the kernel's own to a program of the host (program_link.h). */

#include <linux/mm.h>
#include <linux/net.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uio.h>
#include <linux/unaligned.h>
#include <net/sock.h>

#include <asm/host.h>

#include "../net/link.h"
#include "program_link.h"

/* What is kept for messages at first. Longer ones have it grow. */
#define ROOM	SZ_2K

bool program_link_is_there(const char *program)
{
	unsigned long index, length;
	char name[64];

	for (index = 0; (length = hosted_host->link_name(index, name, sizeof(name))); index++)
		if (length == strlen(program) && !memcmp(name, program, length))
			return true;
	return false;
}

int program_link_send(struct program_link *link, const void *message, u32 length, const void *more,
		      u32 more_length)
{
	__le32 head = cpu_to_le32(length + more_length);
	struct kvec parts[3] = {
		{ .iov_base = &head, .iov_len = sizeof(head) },
		{ .iov_base = (void *)message, .iov_len = length },
		{ .iov_base = (void *)more, .iov_len = more_length },
	};
	struct msghdr msg = { .msg_flags = MSG_NOSIGNAL };
	size_t all = sizeof(head) + length + more_length;
	int sent = kernel_sendmsg(link->sock, &msg, parts, more_length ? 3 : 2, all);

	if (sent < 0)
		return sent;
	return sent == all ? 0 : -EIO;
}

static int link_read(struct program_link *link, u32 length, int flags)
{
	struct kvec part = { .iov_base = link->bytes + link->have, .iov_len = length };
	struct msghdr msg = {};

	return kernel_recvmsg(link->sock, &msg, &part, 1, length, flags);
}

int program_link_message(struct program_link *link, int flags, u32 *length)
{
	for (;;) {
		u32 want = sizeof(__le32);
		int read;

		if (link->have >= sizeof(__le32)) {
			*length = get_unaligned_le32(link->bytes);
			if (!*length || *length > link->most)
				return -EPROTO;
			want += *length;
			if (link->have == want) {
				link->have = 0;
				return 1;
			}
			if (want > link->room) {
				u8 *more = kvmalloc(want, GFP_KERNEL);

				if (!more)
					return -ENOMEM;
				memcpy(more, link->bytes, link->have);
				kvfree(link->bytes);
				link->bytes = more;
				link->room = want;
			}
		}
		read = link_read(link, want - link->have, flags);
		if (read == -EAGAIN)
			return 0;
		if (read <= 0)
			return read ?: -EPIPE;
		link->have += read;
	}
}

static void link_work(struct work_struct *work)
{
	struct program_link *link = container_of(work, struct program_link, work);
	u32 length;
	int whole;

	if (link->ended)
		return;
	while ((whole = program_link_message(link, MSG_DONTWAIT, &length)) > 0) {
		link->take(link, link->bytes + sizeof(__le32), length);
		cond_resched();
	}
	if (whole < 0) {
		link->ended = true;
		link->over(link);
	}
}

/* Called with the host's interrupt. */
static int link_news(struct wait_queue_entry *news, unsigned int mode, int sync, void *key)
{
	schedule_work(&container_of(news, struct program_link, news)->work);
	return 0;
}

void program_link_init(struct program_link *link,
		       void (*take)(struct program_link *link, const u8 *message, u32 length),
		       void (*over)(struct program_link *link))
{
	INIT_WORK(&link->work, link_work);
	link->take = take;
	link->over = over;
}

void program_link_free(struct program_link *link)
{
	if (link->sock)
		sock_release(link->sock);
	link->sock = NULL;
	kvfree(link->bytes);
	link->bytes = NULL;
}

int program_link_open(struct program_link *link, const char *program, u32 most, const u8 *first,
		      u32 length)
{
	int error;

	link->have = 0;
	link->ended = false;
	link->most = most;
	link->room = sizeof(__le32) + min_t(u32, most, ROOM);
	link->bytes = kvmalloc(link->room, GFP_KERNEL);
	if (!link->bytes)
		return -ENOMEM;
	error = hosted_link_connect(program, &link->sock);
	if (error)
		link->sock = NULL;
	else
		error = program_link_send(link, first, length, NULL, 0);
	if (error)
		program_link_free(link);
	return error;
}

void program_link_listen(struct program_link *link)
{
	init_waitqueue_func_entry(&link->news, link_news);
	add_wait_queue(sk_sleep(link->sock->sk), &link->news);
	/* What came before. */
	schedule_work(&link->work);
}

void program_link_leave(struct program_link *link)
{
	remove_wait_queue(sk_sleep(link->sock->sk), &link->news);
	cancel_work_sync(&link->work);
}

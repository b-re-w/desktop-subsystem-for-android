/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HOST_PAGES_H
#define _ASM_HOSTED_HOST_PAGES_H

/*
 * The host's own pages in a guest process, where the host has some (mm/host.c): this kernel
 * sets them aside in the process's memory map.
 */

/*
 * Sets aside the host's pages of the calling thread, whose host thread was just made, and tells
 * the host where they are. false when there is no room for them.
 */
bool hosted_host_thread_pages(void);

struct task_struct;

/*
 * The host thread of `task`, which ended or runs another program, is `gone` (exit_thread): its
 * pages go from the address space they stayed in, if it lives on. One that is not gone may use them
 * still: they stay.
 */
void hosted_host_thread_pages_gone(struct task_struct *task, bool gone);

#endif

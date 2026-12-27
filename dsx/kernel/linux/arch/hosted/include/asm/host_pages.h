/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HOST_PAGES_H
#define _ASM_HOSTED_HOST_PAGES_H

/*
 * The host's own pages in a guest process, where the host has some (mm/host.c): this kernel
 * sets them aside in the process's memory map.
 */

/*
 * Sets aside the host's pages of the calling thread, whose host thread was just made, and tells
 * the host where they are. false when there is no room for them. `begins` says whether the host
 * thread only begins with that, and is not there yet.
 */
bool hosted_host_thread_pages(bool *begins);

#endif

/* SPDX-License-Identifier: Apache-2.0 */
/* Included before every file of the kernel's build tools: what they expect of macOS's C library. */
#ifndef DSX_XNU_HOST_H
#define DSX_XNU_HOST_H

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <errno.h>
#include <fcntl.h>

#define getprogname()           program_invocation_short_name
#define __private_extern__

#endif

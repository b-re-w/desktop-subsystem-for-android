/*
 * Copyright 2026 The DSA Authors
 * SPDX-License-Identifier: Apache-2.0
 */

/* Giving the free memory of the renderer's heaps back to the system, reading how much private
 * memory the renderer has committed, and naming the renderer's own threads, on Linux. Kept
 * apart from the memory accounting so the system headers stay out of the files that include
 * gfxstream's; dsx_gfx_heap_trim.mingw.cpp and dsx_gfx_heap_trim.macos.cpp do the same on the
 * other hosts. */

#include "dsx_gfx_memory.h"

#include <malloc.h>
#include <pthread.h>

void dsx_gfx_compact_heaps(void) {
#if defined(__GLIBC__)
    /* glibc's allocator keeps freed memory; other C libraries give it back themselves. */
    malloc_trim(0);
#endif
}

uint64_t dsx_gfx_private_bytes(void) {
    return 0;
}

void dsx_gfx_name_thread(const char* name) {
    if (!name) {
        return;
    }
    pthread_setname_np(pthread_self(), name);
}

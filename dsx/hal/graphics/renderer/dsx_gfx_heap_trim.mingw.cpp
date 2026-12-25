/*
 * Copyright 2026 The DSA Authors
 * SPDX-License-Identifier: Apache-2.0
 */

/* Giving the free memory of the renderer's heap back to the system, reading how much private
 * memory the renderer has committed, and naming the renderer's own threads, on Windows. Kept
 * apart from the memory accounting so the system headers stay out of the files that include
 * gfxstream's; dsx_gfx_heap_trim.linux.cpp and dsx_gfx_heap_trim.macos.cpp do the same on the
 * other hosts. */

#include "dsx_gfx_memory.h"

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <psapi.h>

void dsx_gfx_compact_heaps(void) {
    /* Only the process's own heap, which the C runtime allocates from too: it always has a lock, so
     * this waits for it as an allocation does. A GPU driver or a library may have made its heap
     * without one, Windows has no call that says so, and compacting such a heap while another
     * thread is in it breaks it. HeapCompact decommits the heap's free pages. */
    HeapCompact(GetProcessHeap(), 0);
}

uint64_t dsx_gfx_private_bytes(void) {
    PROCESS_MEMORY_COUNTERS_EX counters = {};
    counters.cb = sizeof(counters);
    if (!K32GetProcessMemoryInfo(GetCurrentProcess(),
                                 reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&counters),
                                 sizeof(counters))) {
        return 0;
    }
    return counters.PrivateUsage;
}

void dsx_gfx_name_thread(const char* name) {
    if (!name) {
        return;
    }
    wchar_t wide[32] = {};
    for (size_t i = 0; i + 1 < sizeof(wide) / sizeof(wide[0]) && name[i] != '\0'; i++) {
        wide[i] = static_cast<wchar_t>(static_cast<unsigned char>(name[i]));
    }
    SetThreadDescription(GetCurrentThread(), wide);
}

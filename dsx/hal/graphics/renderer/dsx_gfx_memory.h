/*
 * Copyright 2026 The DSA Authors
 * SPDX-License-Identifier: Apache-2.0
 */

/* The parts of the renderer's memory accounting that the rest of the backend calls. */

#ifndef DSX_GFX_MEMORY_H
#define DSX_GFX_MEMORY_H

#include <stdint.h>

/* Starts counting the renderer's Vulkan allocations, and the trim that frees what nothing uses.
 * Called once the renderer is up. */
void dsx_gfx_memory_install(void);
/* Stops the trim and the count. Called before the renderer is torn down. */
void dsx_gfx_memory_uninstall(void);
/* A guest process connected its process pipe, or it closed. */
void dsx_gfx_memory_process_started(void);
void dsx_gfx_memory_process_ended(void);
/* A guest process said who it is on its process pipe: its pid, the user it runs as and its name,
 * which the memory report shows for its device and its ColorBuffers, and the list of the
 * processes that have something in the renderer. Forgotten when its pipe closes. */
void dsx_gfx_memory_process_identified(uint64_t puid, uint32_t pid, uint32_t uid, const char* name);
void dsx_gfx_memory_process_forget(uint64_t puid);

/* Something happened that may leave the trim work: a guest's graphics stream carried commands,
 * a guest process ended, a display was let go of, the shared graphics memory was taken over.
 * Wakes the trim when it sleeps with no time limit; costs an atomic store and load otherwise,
 * so it may be called for every read of a guest's stream (dsx_trim_wake.h). */
void dsx_gfx_trim_work(void);

/* Names the calling thread `name` (at most 15 characters), so a thread list and a test can tell
 * the renderer's own threads from the driver's (dsx_gfx_heap_trim.<host>.cpp). */
void dsx_gfx_name_thread(const char* name);

/* The program's name dsx_gfx_set_program_name gave, or "dsx-gfx" (dsx_gfx_backend.cpp). */
const char* dsx_gfx_program_name(void);

/* The process's heap (dsx_gfx_heap_trim.<host>.cpp): gives the free memory it keeps committed back
 * to the system, as far as each allocator can without moving anything. A heap that a library or
 * the GPU driver made for itself on Windows is left alone. */
void dsx_gfx_compact_heaps(void);
/* The process's private committed bytes, or 0 where the system does not say. */
uint64_t dsx_gfx_private_bytes(void);

#endif /* DSX_GFX_MEMORY_H */

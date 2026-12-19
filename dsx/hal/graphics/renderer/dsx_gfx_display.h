/*
 * Copyright 2026 The DSA Authors
 * SPDX-License-Identifier: Apache-2.0
 */

/* The parts of the per-display presentation that the rest of the backend calls. */

#ifndef DSX_GFX_DISPLAY_H
#define DSX_GFX_DISPLAY_H

/* Stops the presentation thread and frees what it imported. Called before the renderer is
 * torn down. */
void dsx_gfx_display_shutdown(void);

#endif /* DSX_GFX_DISPLAY_H */

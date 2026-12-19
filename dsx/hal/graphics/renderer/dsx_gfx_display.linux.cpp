/*
 * Copyright 2026 The DSA Authors
 * SPDX-License-Identifier: Apache-2.0
 */

/* The per-display presentation on Linux: the shared presentation
 * (dsx_gfx_display_presenter.cpp) hands every frame over as a dmabuf or as pixels, and Linux
 * has no way of its own before them. There is no IOSurface to copy into. */

#include "dsx_gfx_display_presenter.h"

namespace dsx::display {

/* Linux keeps nothing of its own for the frames it hands over. */
struct HostState {};

void free_host_state(HostState* state) { delete state; }

bool present_on_host(PixelPresenter&, uint32_t, const PendingFrame&) { return false; }

void forget_on_host(PixelPresenter&, const std::vector<uint32_t>&) {}

void host_device_changed(PixelPresenter&) {}

void host_stop(VkEmulation&, PixelPresenter&) {}

}  // namespace dsx::display

extern "C" DSX_GFX_EXPORT int dsx_gfx_set_display_iosurface_callbacks(
    dsx_display_iosurface_fn, dsx_display_iosurface_frame_fn, dsx_display_pixels_fn, void*) {
    return -1;
}

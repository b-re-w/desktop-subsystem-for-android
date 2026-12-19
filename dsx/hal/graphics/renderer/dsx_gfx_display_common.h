/*
 * Copyright 2026 The DSA Authors
 * SPDX-License-Identifier: Apache-2.0
 */

/* What every host's per-display presentation shares: the headers it builds on, and the wait
 * for a copy into a task window. Each host's presentation is its own file
 * (dsx_gfx_display.mingw.cpp on Windows, dsx_gfx_display_presenter.cpp with
 * dsx_gfx_display.linux.cpp or dsx_gfx_display.macos.cpp elsewhere); this header is included
 * only by them. */

#ifndef DSX_GFX_DISPLAY_COMMON_H
#define DSX_GFX_DISPLAY_COMMON_H

#include "dsx_gfx_backend.h"
#include "dsx_frame_crop.h"
#include "dsx_gfx_display.h"
#include "dsx_gfx_memory.h"

#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "FrameBuffer.h"
#include "dsx_compose_guard.h"
#include "dsx_copy_bands.h"
#include "dsx_copy_wait.h"
#include "dsx_device_remake.h"
#include "host-common/logging.h"
#include "host-common/misc.h"
#include "host-common/multi_display_agent.h"
#include "vulkan/BorrowedImageVk.h"
#include "vulkan/VkCommonOperations.h"

namespace dsx::display {

/* The generation the presentation follows while the renderer's device is being made again:
 * none, so the objects made on the old device are forgotten. */
inline constexpr uint64_t kNoDevice = ~uint64_t{0};

/* Waits for the copy `fence` follows, never without an end (dsx_copy_wait.h), and says how
 * long it took in `took_ns`. A finished copy's fence is reset for the next one; a hung one's
 * is left alone, and the device is suspected lost, so the renderer checks it before its next
 * operation. */
inline dsx::CopyEnd finish_copy(gfxstream::vk::VkEmulation& emu, VkFence fence,
                                uint64_t* took_ns) {
    gfxstream::vk::VulkanDispatch* vk = emu.getDeviceDispatch();
    VkDevice device = emu.getDevice();
    const auto started = std::chrono::steady_clock::now();
    /* In slices, so a loss another thread found ends the wait at once: the device lock this
     * thread holds is what making the device again waits for. */
    const dsx::CopyEnd end = dsx::wait_for_copy([&](uint64_t timeout_ns) {
        const dsx::GpuWait waited = dsx::wait_bounded(
            [&](uint64_t slice_ns) {
                switch (vk->vkWaitForFences(device, 1, &fence, VK_TRUE, slice_ns)) {
                    case VK_SUCCESS:
                        return dsx::GpuWait::Signaled;
                    case VK_TIMEOUT:
                        return dsx::GpuWait::Timeout;
                    case VK_ERROR_DEVICE_LOST:
                        return dsx::GpuWait::DeviceLost;
                    default:
                        return dsx::GpuWait::Failed;
                }
            },
            [&] { return !emu.deviceUsable(); }, timeout_ns);
        switch (waited) {
            case dsx::GpuWait::Signaled:
                return dsx::FenceWait::Signaled;
            case dsx::GpuWait::Timeout:
                return dsx::FenceWait::Timeout;
            case dsx::GpuWait::DeviceLost:
            case dsx::GpuWait::GivenUp:
                return dsx::FenceWait::DeviceLost;
            case dsx::GpuWait::Failed:
                break;
        }
        return dsx::FenceWait::Failed;
    });
    *took_ns = static_cast<uint64_t>(std::chrono::duration_cast<std::chrono::nanoseconds>(
                                         std::chrono::steady_clock::now() - started)
                                         .count());
    switch (end) {
        case dsx::CopyEnd::Done:
            vk->vkResetFences(device, 1, &fence);
            break;
        case dsx::CopyEnd::DeviceLost:
            emu.noteDeviceLost();
            break;
        case dsx::CopyEnd::Hung:
            emu.suspectDeviceLost();
            break;
    }
    return end;
}

/* Whether a slow copy may be logged now: at most one line every two seconds, so a GPU that
 * stays slow does not fill the log. */
inline bool slow_copy_may_log() {
    static std::mutex mutex;
    static std::chrono::steady_clock::time_point last;
    std::lock_guard<std::mutex> lock(mutex);
    const auto now = std::chrono::steady_clock::now();
    if (last.time_since_epoch().count() != 0 && now - last < std::chrono::seconds(2)) {
        return false;
    }
    last = now;
    return true;
}

}  // namespace dsx::display

#endif /* DSX_GFX_DISPLAY_COMMON_H */

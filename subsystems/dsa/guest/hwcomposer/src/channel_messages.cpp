// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "channel_messages.h"

#include <string>

#include "envelope.pb.h"

namespace dsa::hwc {

namespace v1 = ::dsx::control::v1;

ChannelEvent decodeChannelFrame(const uint8_t* data, size_t size) {
    v1::Envelope envelope;
    if (!envelope.ParseFromArray(data, static_cast<int>(size))) {
        return std::monostate{};
    }
    switch (envelope.body_case()) {
        case v1::Envelope::kGuestWindowUpdated: {
            const v1::GuestWindowUpdated& updated = envelope.guest_window_updated();
            const v1::Rect& b = updated.bounds();
            return TaskUpdate{updated.window_id(), Rect{b.left(), b.top(), b.right(), b.bottom()},
                              updated.has_overlay()};
        }
        case v1::Envelope::kGuestWindowRemoved:
            return TaskEnd{envelope.guest_window_removed().window_id()};
        case v1::Envelope::kRequestGuestWindowFrame:
            return FrameRequest{envelope.request_guest_window_frame().window_id()};
        case v1::Envelope::kSystem:
            if (envelope.system().has_display_size()) {
                const auto& size = envelope.system().display_size();
                return DisplayGrowth{size.width(), size.height()};
            }
            return std::monostate{};
        case v1::Envelope::kDisplayVsync:
            return HostVsync{envelope.display_vsync().since_vblank_ns(),
                             envelope.display_vsync().period_ns()};
        default:
            return std::monostate{};
    }
}

std::vector<uint8_t> encodeTaskFrames(int32_t task, uint32_t displayId) {
    v1::Envelope envelope;
    v1::GuestWindowFrames* frames = envelope.mutable_guest_window_frames();
    frames->set_window_id(task);
    frames->set_display_id(displayId);
    const std::string bytes = envelope.SerializeAsString();
    return std::vector<uint8_t>(bytes.begin(), bytes.end());
}

}  // namespace dsa::hwc

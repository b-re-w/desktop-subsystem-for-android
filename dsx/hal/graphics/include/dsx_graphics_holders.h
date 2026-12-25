// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Which guest processes have something in the renderer that they go on with.
//
// The window manager ends an idle renderer to give its memory back, and a guest whose window is
// minimized counts as idle. An app that draws again after that finds its Vulkan device lost, and
// makes another; but a hardware bitmap's pixels exist only in the renderer's ColorBuffer, so
// each picture it kept that way is empty from then on. So the renderer says which processes have
// a device, and which have a ColorBuffer open, and the window manager keeps it for the apps.
//
// Every change comes from the call that makes it: a process pipe that says who the process is or
// closes, a device made or destroyed, a process's first ColorBuffer opened or its last one closed
// (patches/0061). Nothing looks again on a timer.

#pragma once

#include <cstdint>
#include <iterator>
#include <map>
#include <mutex>
#include <string>
#include <utility>
#include <vector>

namespace dsx {

class GraphicsHolders {
   public:
    // One process as it said who it is, with something in the renderer.
    struct Holder {
        uint32_t pid = 0;
        uint32_t uid = 0;
        std::string name;
        bool device = false;
        bool colorBuffers = false;

        bool operator==(const Holder& other) const {
            return pid == other.pid && uid == other.uid && name == other.name &&
                   device == other.device && colorBuffers == other.colorBuffers;
        }
    };

    // Each of these returns whether the list changed, so that the caller tells of it only then.
    // `puid` is the renderer's number for the process; 0 is the renderer itself, which is
    // nobody's.

    // The process said who it is on its process pipe.
    bool identified(uint64_t puid, uint32_t pid, uint32_t uid, std::string name) {
        return change(puid, [&](Process& process) {
            process.identified = true;
            process.pid = pid;
            process.uid = uid;
            process.name = std::move(name);
        });
    }

    // The process made `device`. A device named twice counts once.
    bool deviceMade(uint64_t puid, const void* device) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (puid == 0 || !devices_.emplace(device, puid).second) {
            return false;
        }
        return changeLocked(puid, [](Process& process) { process.devices++; });
    }

    // `device` was destroyed. One that is no guest's changes nothing.
    bool deviceGone(const void* device) {
        std::lock_guard<std::mutex> lock(mutex_);
        const auto found = devices_.find(device);
        if (found == devices_.end()) {
            return false;
        }
        const uint64_t puid = found->second;
        devices_.erase(found);
        return changeLocked(puid, [](Process& process) {
            if (process.devices > 0) {
                process.devices--;
            }
        });
    }

    // The process opened its first ColorBuffer (`holds`), or closed its last one.
    bool colorBuffers(uint64_t puid, bool holds) {
        return change(puid, [&](Process& process) { process.color_buffers = holds; });
    }

    // The process ended, and what it had is gone.
    bool ended(uint64_t puid) {
        std::lock_guard<std::mutex> lock(mutex_);
        for (auto it = devices_.begin(); it != devices_.end();) {
            it = it->second == puid ? devices_.erase(it) : std::next(it);
        }
        return changeLocked(puid, [](Process& process) { process = Process(); });
    }

    // The processes that said who they are and have something, in the order they came. One that
    // did not say is a part of the system (the hwcomposer), which makes what it had again.
    std::vector<Holder> list() const {
        std::lock_guard<std::mutex> lock(mutex_);
        std::vector<Holder> list;
        for (const auto& [puid, process] : processes_) {
            if (process.listed()) {
                list.push_back(process.holder());
            }
        }
        return list;
    }

   private:
    struct Process {
        bool identified = false;
        uint32_t pid = 0;
        uint32_t uid = 0;
        std::string name;
        uint32_t devices = 0;
        bool color_buffers = false;

        bool listed() const { return identified && (devices > 0 || color_buffers); }
        Holder holder() const { return Holder{pid, uid, name, devices > 0, color_buffers}; }
    };

    template <typename Change>
    bool change(uint64_t puid, Change&& change) {
        std::lock_guard<std::mutex> lock(mutex_);
        return changeLocked(puid, std::forward<Change>(change));
    }

    template <typename Change>
    bool changeLocked(uint64_t puid, Change&& change) {
        if (puid == 0) {
            return false;
        }
        Process& process = processes_[puid];
        const bool listed = process.listed();
        const Holder before = process.holder();
        change(process);
        const bool changed =
            process.listed() != listed || (listed && !(process.holder() == before));
        if (!process.identified && process.devices == 0 && !process.color_buffers) {
            processes_.erase(puid);
        }
        return changed;
    }

    mutable std::mutex mutex_;
    std::map<uint64_t, Process> processes_;
    std::map<const void*, uint64_t> devices_;
};

}  // namespace dsx

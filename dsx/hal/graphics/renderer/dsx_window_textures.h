// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Which textures of the task windows the renderer has imported.
//
// A window whose texture the desktop's compositor shows itself has a few textures its frames
// take turns between. Each is imported once and found again by its handle for every later
// frame. How many a window has is the embedder's to decide, and no number stands here: an import
// is kept for exactly as long as the embedder holds the texture's handle for the renderer, and
// goes when the embedder says it let go of it, or when the display is shown nowhere.

#ifndef DSX_WINDOW_TEXTURES_H
#define DSX_WINDOW_TEXTURES_H

#include <cstddef>
#include <cstdint>
#include <map>
#include <utility>

namespace dsx {

// `Import` is what importing a texture made. `destroy` takes one by reference and frees it.
template <typename Import>
class WindowTextures {
   public:
    // The import of `handle` for `display`, or null when it was not imported yet. It stays
    // where it is until it is let go of.
    Import* find(uint32_t display, void* handle) {
        auto all = held_.find(display);
        if (all == held_.end()) {
            return nullptr;
        }
        auto one = all->second.find(handle);
        return one == all->second.end() ? nullptr : &one->second;
    }

    // Keeps the import of `handle`, which `find` did not know.
    Import* keep(uint32_t display, void* handle, Import import) {
        return &(held_[display][handle] = std::move(import));
    }

    // The embedder let go of `handle`: its value may name another texture from now on.
    template <typename Destroy>
    void let_go(uint32_t display, void* handle, Destroy destroy) {
        auto all = held_.find(display);
        if (all == held_.end()) {
            return;
        }
        auto one = all->second.find(handle);
        if (one != all->second.end()) {
            destroy(one->second);
            all->second.erase(one);
        }
        if (all->second.empty()) {
            held_.erase(all);
        }
    }

    // The display is shown nowhere now.
    template <typename Destroy>
    void forget(uint32_t display, Destroy destroy) {
        auto all = held_.find(display);
        if (all == held_.end()) {
            return;
        }
        for (auto& one : all->second) {
            destroy(one.second);
        }
        held_.erase(all);
    }

    // Nothing is shown any more.
    template <typename Destroy>
    void clear(Destroy destroy) {
        for (auto& all : held_) {
            for (auto& one : all.second) {
                destroy(one.second);
            }
        }
        held_.clear();
    }

    // The device the imports were made on is gone, and they went with it: there is nothing to
    // destroy, and each texture is imported again on the new device.
    void device_lost() { held_.clear(); }

    size_t count(uint32_t display) const {
        auto all = held_.find(display);
        return all == held_.end() ? 0 : all->second.size();
    }

   private:
    std::map<uint32_t, std::map<void*, Import>> held_;
};

}  // namespace dsx

#endif  // DSX_WINDOW_TEXTURES_H

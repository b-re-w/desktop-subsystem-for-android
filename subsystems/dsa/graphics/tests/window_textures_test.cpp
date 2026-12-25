// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The textures a task window's frames take turns between are imported once each, and an import
// goes at the event that ends it: a new size, a closed window, a lost device.

#include <cstdint>
#include <cstdio>
#include <vector>

#include "dsx_window_textures.h"

namespace {

int failures = 0;

void check(bool ok, const char* test, const char* what) {
    if (!ok) {
        std::fprintf(stderr, "%s: %s\n", test, what);
        failures++;
    }
}

void* handle(uintptr_t value) { return reinterpret_cast<void*>(value); }

// Imports as the presentation does: what is not held is imported, and counted.
struct Renderer {
    dsx::WindowTextures<int> textures;
    int imported = 0;
    std::vector<int> destroyed;

    int frame(uint32_t display, uintptr_t texture) {
        int* held = textures.find(display, handle(texture));
        if (!held) {
            held = textures.keep(display, handle(texture), ++imported);
        }
        return *held;
    }
    void let_go(uint32_t display, uintptr_t texture) {
        textures.let_go(display, handle(texture), [this](int& each) { destroyed.push_back(each); });
    }
    void forget(uint32_t display) {
        textures.forget(display, [this](int& each) { destroyed.push_back(each); });
    }
};

void fr58_three_textures_in_turn_are_imported_once_each() {
    const char* test = __func__;
    Renderer renderer;
    for (int turn = 0; turn < 100; turn++) {
        for (uintptr_t texture = 1; texture <= 3; texture++) {
            check(renderer.frame(3, texture) == int(texture), test, "each keeps its own import");
        }
    }
    check(renderer.imported == 3, test, "three imports for three hundred frames");
    check(renderer.destroyed.empty(), test, "none is destroyed while the window has it");
}

void nfr1_the_textures_of_an_old_size_go_when_they_are_let_go_of() {
    const char* test = __func__;
    Renderer renderer;
    renderer.frame(3, 1);
    renderer.frame(3, 2);
    renderer.frame(4, 1);
    renderer.let_go(3, 1);
    renderer.let_go(3, 2);
    check(renderer.destroyed == std::vector<int>({1, 2}), test, "both old ones are destroyed");
    // The system gives a closed handle's value to the next one.
    check(renderer.frame(3, 1) == 4, test, "a new texture with an old handle value is imported");
    check(renderer.textures.count(3) == 1, test, "only the new one is held");
    check(renderer.textures.count(4) == 1, test, "another window keeps its own");
    renderer.let_go(3, 7);
    check(renderer.destroyed.size() == 2, test, "a handle never imported is no matter");
}

void nfr2_a_closed_window_and_the_end_take_every_import() {
    const char* test = __func__;
    Renderer renderer;
    for (uintptr_t texture = 1; texture <= 3; texture++) {
        renderer.frame(3, texture);
    }
    renderer.frame(4, 9);
    renderer.forget(3);
    check(renderer.destroyed.size() == 3, test, "the closed window's three");
    renderer.textures.clear([&](int& each) { renderer.destroyed.push_back(each); });
    check(renderer.destroyed.size() == 4, test, "and at the end the rest");
    check(renderer.textures.count(4) == 0, test, "nothing is held");
}

void nfr5_a_lost_device_drops_the_imports_and_each_is_made_again_once() {
    const char* test = __func__;
    Renderer renderer;
    for (uintptr_t texture = 1; texture <= 3; texture++) {
        renderer.frame(3, texture);
    }
    renderer.textures.device_lost();
    check(renderer.destroyed.empty(), test, "nothing is destroyed on a device that is gone");
    for (int turn = 0; turn < 5; turn++) {
        for (uintptr_t texture = 1; texture <= 3; texture++) {
            renderer.frame(3, texture);
        }
    }
    check(renderer.imported == 6, test, "each once more");
}

}  // namespace

int main() {
    fr58_three_textures_in_turn_are_imported_once_each();
    nfr1_the_textures_of_an_old_size_go_when_they_are_let_go_of();
    nfr2_a_closed_window_and_the_end_take_every_import();
    nfr5_a_lost_device_drops_the_imports_and_each_is_made_again_once();
    if (failures != 0) {
        return 1;
    }
    std::puts("window_textures_test: ok");
    return 0;
}

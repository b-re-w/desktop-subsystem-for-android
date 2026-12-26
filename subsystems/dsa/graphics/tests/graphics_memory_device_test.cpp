// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// A guest process's use of /dev/dsa_graphics_memory (dsx_graphics_memory_device.h) while the
// host's renderer rests and comes back, over a kernel the test plays. A file belongs to the
// renderer that was there when it was opened, as in the hosted kernel's driver.

#include "dsx_graphics_memory_device.h"

#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <map>
#include <set>
#include <utility>
#include <vector>

#if defined(__linux__)
static int failures = 0;

#define EXPECT(cond)                                                                 \
    do {                                                                             \
        if (!(cond)) {                                                               \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                              \
        }                                                                            \
    } while (0)

namespace {

constexpr uint64_t kPiece = 65536;

struct FakeKernel {
    // The renderer that is there now; 0 for none.
    uint64_t renderer = 0;
    int nextFd = 10;
    // Each open file, and the renderer it was opened on.
    std::map<int, uint64_t> files;
    // The grants files hold: the file and the grant's offset.
    std::set<std::pair<int, uint64_t>> bound;
    // Every bind, unmap and release, in order: what, the file (0 for an unmap).
    std::vector<std::pair<char, int>> said;
};

FakeKernel gKernel;
uint8_t gMemory[4 * kPiece];

dsx::GraphicsMemoryCalls fakeCalls() {
    dsx::GraphicsMemoryCalls calls;
    calls.open = [](const char*) {
        if (gKernel.renderer == 0) {
            errno = ENODEV;
            return -1;
        }
        gKernel.files[gKernel.nextFd] = gKernel.renderer;
        return gKernel.nextFd++;
    };
    calls.close = [](int fd) {
        gKernel.files.erase(fd);
        return 0;
    };
    calls.control = [](int fd, unsigned long request, void* arg) {
        const bool there = gKernel.files.at(fd) == gKernel.renderer;
        if (request == dsx::kGraphicsMemoryInfoIoctl) {
            auto* info = static_cast<dsx::GraphicsMemoryInfo*>(arg);
            *info = {};
            if (there) {
                info->length = sizeof(gMemory);
                info->regionId = gKernel.renderer;
            }
            return 0;
        }
        if (request == dsx::kGraphicsMemoryBindIoctl) {
            gKernel.said.emplace_back('b', fd);
            if (!there) return -1;
            gKernel.bound.emplace(fd, static_cast<dsx::GraphicsMemoryGrantArg*>(arg)->offset);
            return 0;
        }
        gKernel.said.emplace_back('r', fd);
        return gKernel.bound.erase({fd, *static_cast<uint64_t*>(arg)}) ? 0 : -1;
    };
    // The two renderers' memories are at different addresses.
    calls.map = [](int fd, uint64_t offset, uint64_t) {
        return static_cast<void*>(gMemory + (gKernel.files.at(fd) - 1) * 2 * kPiece + offset);
    };
    calls.munmap = [](void*, size_t) {
        gKernel.said.emplace_back('u', 0);
        return 0;
    };
    return calls;
}

}  // namespace

static void pr7_a_process_that_found_no_renderer_maps_the_memory_of_the_next_one() {
    // The first answer stayed for as long as the process lived.
    gKernel = FakeKernel{};
    dsx::GraphicsMemoryDevice device(fakeCalls());
    const char* why = nullptr;
    EXPECT(!device.ask(&why));
    EXPECT(why != nullptr);
    EXPECT(device.map(0, kPiece, 7) == nullptr);

    gKernel.renderer = 1;
    EXPECT(device.ask(&why));
    EXPECT(why == nullptr);
    EXPECT(device.info().regionId == 1);
    EXPECT(device.map(0, kPiece, 7) != nullptr);
}

static void pr7_a_process_that_lives_on_maps_the_next_renderers_memory() {
    gKernel = FakeKernel{};
    gKernel.renderer = 1;
    dsx::GraphicsMemoryDevice device(fakeCalls());
    const char* why = nullptr;
    EXPECT(device.ask(&why));
    // Asked again of the same renderer, the file stays.
    EXPECT(device.ask(&why));
    EXPECT(gKernel.files.size() == 1);
    uint8_t* old = device.map(0, kPiece, 7);
    EXPECT(old != nullptr);

    // It rests: the process finds none, and still holds what it mapped.
    gKernel.renderer = 0;
    EXPECT(!device.ask(&why));
    EXPECT(why != nullptr);
    EXPECT(device.ask(nullptr));
    EXPECT(gKernel.bound.size() == 1);

    gKernel.renderer = 2;
    EXPECT(device.ask(&why));
    EXPECT(device.info().regionId == 2);
    uint8_t* next = device.map(0, kPiece, 8);
    EXPECT(next != nullptr && next != old);
    EXPECT(gKernel.files.size() == 2);

    // The old grant has the new one's offset: it is let go on the file it was bound to, which
    // closes with it.
    gKernel.said.clear();
    device.unmap(old, 0, kPiece);
    EXPECT((gKernel.said == std::vector<std::pair<char, int>>{{'u', 0}, {'r', 10}}));
    EXPECT(gKernel.files.size() == 1 && gKernel.files.count(11) == 1);
    EXPECT(gKernel.bound == (std::set<std::pair<int, uint64_t>>{{11, 0}}));
    device.unmap(next, 0, kPiece);
    EXPECT(gKernel.bound.empty());
    // Let go of twice, it asks nothing of the kernel.
    gKernel.said.clear();
    device.unmap(next, 0, kPiece);
    EXPECT(gKernel.said.empty());
}

int main() {
    pr7_a_process_that_found_no_renderer_maps_the_memory_of_the_next_one();
    pr7_a_process_that_lives_on_maps_the_next_renderers_memory();
    if (failures) {
        std::fprintf(stderr, "%d failures\n", failures);
        return 1;
    }
    std::puts("graphics memory device: all passed");
    return 0;
}
#else
int main() {
    std::puts("graphics memory device: Linux only");
    return 0;
}
#endif

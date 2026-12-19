// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Why each allocation on a guest's device is what it is (dsx_allocation_note.h), run on the
// build machine.

#include "dsx_allocation_note.h"

#include <cstdio>
#include <string>
#include <thread>

static int failures = 0;

#define EXPECT(cond)                                                                \
    do {                                                                            \
        if (!(cond)) {                                                              \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                             \
        }                                                                           \
    } while (0)

static bool contains(const std::string& text, const char* part) {
    return text.find(part) != std::string::npos;
}

// nfr1: an allocation with no note was the renderer's own on the guest's device (a window
// image's staging buffer, a decoder's buffer), not the guest's vkAllocateMemory.
static void nfr1_an_allocation_without_a_note_is_the_renderers_own() {
    EXPECT(dsx::takeAllocationNote() == dsx::AllocationWhy::RendererOwn);
    EXPECT(contains(dsx::allocationWhyText(dsx::AllocationWhy::RendererOwn), "renderer"));
}

// nfr1: a note is taken by the next allocation on the same thread and by no later one.
static void nfr1_a_note_goes_to_the_next_allocation_only() {
    dsx::noteAllocation(dsx::AllocationWhy::DeviceNotShared);
    EXPECT(dsx::takeAllocationNote() == dsx::AllocationWhy::DeviceNotShared);
    EXPECT(dsx::takeAllocationNote() == dsx::AllocationWhy::RendererOwn);
}

// nfr1: a note made on one render thread never reaches another thread's allocation.
static void nfr1_a_note_stays_on_its_thread() {
    dsx::noteAllocation(dsx::AllocationWhy::Granted);
    dsx::AllocationWhy seen = dsx::AllocationWhy::Granted;
    std::thread other([&seen] { seen = dsx::takeAllocationNote(); });
    other.join();
    EXPECT(seen == dsx::AllocationWhy::RendererOwn);
    EXPECT(dsx::takeAllocationNote() == dsx::AllocationWhy::Granted);
}

// nfr1: both reasons that used to be silent are said: the device that never said it maps the
// shared memory, and memory a gfxstream feature allocates itself.
static void nfr1_the_silent_reasons_are_said() {
    EXPECT(contains(dsx::allocationWhyText(dsx::AllocationWhy::DeviceNotShared),
                    "never said this device maps"));
    EXPECT(contains(dsx::allocationWhyText(dsx::AllocationWhy::FeatureAllocates),
                    "gfxstream feature"));
    for (int why = 0; why <= static_cast<int>(dsx::AllocationWhy::ImportRefused); why++) {
        const std::string text = dsx::allocationWhyText(static_cast<dsx::AllocationWhy>(why));
        EXPECT(!text.empty() && text != "?");
    }
}

// nfr1: a line names the size, the memory type and its flags, what the memory is dedicated to
// and why.
static void nfr1_a_line_names_the_type_the_dedicated_target_and_why() {
    dsx::AllocationRecord record;
    record.bytes = 6684672;
    record.memoryType = 2;
    record.typeFlags = dsx::kTypeDeviceLocal | dsx::kTypeHostVisible | dsx::kTypeHostCached;
    record.dedicated = dsx::Dedicated::Buffer;
    record.why = dsx::AllocationWhy::RendererOwn;
    const std::string line = dsx::allocationColumns(record);
    EXPECT(contains(line, "6684672\t2\tdevice-local host-visible cached\tbuffer\t"));
    EXPECT(contains(line, "made by the renderer"));
    EXPECT(dsx::memoryTypeText(0) == "none");
    EXPECT(dsx::memoryTypeText(dsx::kTypeHostVisible | dsx::kTypeHostCoherent) ==
           "host-visible coherent");
    EXPECT(std::string(dsx::dedicatedText(dsx::Dedicated::Nothing)) == "-");
    EXPECT(std::string(dsx::dedicatedText(dsx::Dedicated::Image)) == "image");
}

// nfr1: a grant over 16 MiB is named again above the list with its process, size, memory type
// and age, so it can be matched with the guest's line that says what it is for; every line
// ends with its age.
static void nfr1_a_large_grant_is_named_with_its_age() {
    dsx::AllocationRecord grant;
    grant.bytes = 67174400;
    grant.memoryType = 2;
    grant.typeFlags = dsx::kTypeDeviceLocal | dsx::kTypeHostVisible | dsx::kTypeHostCoherent |
                      dsx::kTypeHostCached;
    grant.why = dsx::AllocationWhy::Granted;
    EXPECT(dsx::isLargeGrantRecord(grant));
    const std::string note = dsx::largeGrantNote("/system/bin/surfaceflinger (pid 500)", grant,
                                                 dsx::ageText(5000000, 1500000));
    EXPECT(note ==
           "# Large grant: /system/bin/surfaceflinger (pid 500), 67174400 bytes, memory type 2 "
           "(device-local host-visible coherent cached), made 3.5 s ago. The guest's log names "
           "what it is for (dsa-vk large grant).");
    dsx::AllocationRecord small = grant;
    small.bytes = 1114112;
    EXPECT(!dsx::isLargeGrantRecord(small));
    dsx::AllocationRecord gpuOnly = grant;
    gpuOnly.why = dsx::AllocationWhy::GpuOnly;
    EXPECT(!dsx::isLargeGrantRecord(gpuOnly));
    EXPECT(dsx::ageText(10, 0) == "-");
    EXPECT(dsx::ageText(10, 20) == "-");
    EXPECT(dsx::ageText(2000000, 1000000) == "1.0");
}

static void pr7_gpu_only_memory_is_listed_as_the_type_the_guest_asked_for() {
    // The device-only type is backed by Arc's device-local host-visible coherent cached type.
    const uint32_t backing = dsx::kTypeDeviceLocal | dsx::kTypeHostVisible |
                             dsx::kTypeHostCoherent | dsx::kTypeHostCached;
    EXPECT(dsx::guestTypeFlags(backing, dsx::AllocationWhy::GpuOnly) == dsx::kTypeDeviceLocal);
    EXPECT(dsx::memoryTypeText(dsx::guestTypeFlags(backing, dsx::AllocationWhy::GpuOnly)) ==
           "device-local");
    // Everything else keeps the flags of its type.
    EXPECT(dsx::guestTypeFlags(backing, dsx::AllocationWhy::Granted) == backing);
    EXPECT(dsx::guestTypeFlags(backing, dsx::AllocationWhy::RendererOwn) == backing);
    dsx::AllocationRecord record;
    record.bytes = 1 << 20;
    record.memoryType = 0;
    record.typeFlags = dsx::guestTypeFlags(backing, dsx::AllocationWhy::GpuOnly);
    record.why = dsx::AllocationWhy::GpuOnly;
    EXPECT(dsx::allocationColumns(record).find("host-visible") == std::string::npos);
}

int main() {
    pr7_gpu_only_memory_is_listed_as_the_type_the_guest_asked_for();
    nfr1_a_large_grant_is_named_with_its_age();
    nfr1_an_allocation_without_a_note_is_the_renderers_own();
    nfr1_a_note_goes_to_the_next_allocation_only();
    nfr1_a_note_stays_on_its_thread();
    nfr1_the_silent_reasons_are_said();
    nfr1_a_line_names_the_type_the_dedicated_target_and_why();
    if (failures) {
        std::fprintf(stderr, "%d failures\n", failures);
        return 1;
    }
    std::puts("allocation notes: all passed");
    return 0;
}

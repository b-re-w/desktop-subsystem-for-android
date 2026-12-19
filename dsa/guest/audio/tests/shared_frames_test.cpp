// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Frames in memory the HAL maps with the host: the layout the HAL writes is the one the host
// reads (dsx_transport::shared), a large frame goes there and only its place on the stream, a
// small one or one without room stays on the stream, and the host's frames are found where it
// put them. A memfd stands for the connection, which maps the same way.

#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

#include <cstring>
#include <vector>

#include "shared_frames.h"
#include "test_main.h"

using dsa::device_ports::kLargeFrame;
using dsa::device_ports::kMarkLength;
using dsa::device_ports::kSharedPiece;
using dsa::device_ports::SharedFrames;

namespace {

// A connection's memory: as many bytes as the kernel would share.
int connection(size_t bytes) {
    const int fd = memfd_create("shared frames test", MFD_CLOEXEC);
    if (fd >= 0 && ftruncate(fd, static_cast<off_t>(bytes)) != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

uint64_t word(const uint8_t* base, size_t at) {
    uint64_t value;
    std::memcpy(&value, base + at, sizeof(value));
    return value;
}

std::vector<uint8_t> pattern(size_t size, uint8_t seed) {
    std::vector<uint8_t> bytes(size);
    for (size_t i = 0; i < size; ++i) bytes[i] = static_cast<uint8_t>(i * 7 + seed);
    return bytes;
}

}  // namespace

TEST(d5_the_hal_lays_the_memory_out_as_the_host_reads_it) {
    const int fd = connection(2 * kSharedPiece);
    EXPECT_TRUE(fd >= 0);
    SharedFrames shared;
    EXPECT_TRUE(shared.map(fd, 8192, 4096, 4096));
    // The host's own view of the same pages.
    auto* host = static_cast<uint8_t*>(
        mmap(nullptr, 2 * kSharedPiece, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    EXPECT_TRUE(std::memcmp(host, "DSXFRAME", 8) == 0);
    EXPECT_EQ(word(host, 8), 64u);
    EXPECT_EQ(word(host, 16), 8192u);
    EXPECT_EQ(word(host, 24), 64u + 8192u);
    EXPECT_EQ(word(host, 32), 4096u);
    // The device's own part begins at a whole piece, and goes to the end.
    EXPECT_EQ(word(host, 56), kSharedPiece);
    EXPECT_TRUE(shared.own() != nullptr);
    EXPECT_EQ(shared.ownLength(), kSharedPiece);
    munmap(host, 2 * kSharedPiece);
    close(fd);
}

TEST(d5_a_large_frame_goes_in_the_memory_and_its_place_on_the_stream) {
    const int fd = connection(kSharedPiece);
    SharedFrames shared;
    EXPECT_TRUE(shared.map(fd, 16384, 16384));
    auto* host = static_cast<uint8_t*>(
        mmap(nullptr, kSharedPiece, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    uint8_t mark[kMarkLength];
    // Small: it stays on the stream.
    EXPECT_TRUE(!shared.put(pattern(kLargeFrame - 1, 0).data(), kLargeFrame - 1, mark));
    const std::vector<uint8_t> sound = pattern(10000, 1);
    EXPECT_TRUE(shared.put(sound.data(), sound.size(), mark));
    size_t size = 0;
    EXPECT_TRUE(SharedFrames::inMemory(mark, &size));
    EXPECT_EQ(size, sound.size());
    const uint64_t at = SharedFrames::position(mark + 4);
    EXPECT_TRUE(std::memcmp(host + 64 + at % 16384, sound.data(), sound.size()) == 0);
    // Not taken yet: the next does not fit, and is not waited for.
    EXPECT_TRUE(!shared.put(sound.data(), sound.size(), mark));
    // The host took it: the next goes at the part's beginning, since it would not fit behind.
    const uint64_t taken = at + sound.size();
    std::memcpy(host + 40, &taken, sizeof(taken));
    EXPECT_TRUE(shared.put(sound.data(), sound.size(), mark));
    EXPECT_EQ(SharedFrames::position(mark + 4) % 16384, 0u);
    munmap(host, kSharedPiece);
    close(fd);
}

TEST(d5_the_hosts_frame_is_found_where_it_put_it_and_nowhere_else) {
    const int fd = connection(kSharedPiece);
    SharedFrames shared;
    EXPECT_TRUE(shared.map(fd, 4096, 16384));
    auto* host = static_cast<uint8_t*>(
        mmap(nullptr, kSharedPiece, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    const std::vector<uint8_t> picture = pattern(3000, 2);
    std::memcpy(host + 64 + 4096 + 100, picture.data(), picture.size());
    const uint8_t* found = shared.find(picture.size(), 16384 * 3 + 100);
    EXPECT_TRUE(found != nullptr && std::memcmp(found, picture.data(), picture.size()) == 0);
    shared.taken(picture.size(), 16384 * 3 + 100);
    EXPECT_EQ(word(host, 48), 16384u * 3 + 100 + picture.size());
    // A place past the part's end, or a frame larger than the part, is no frame.
    EXPECT_TRUE(shared.find(picture.size(), 16384 - 10) == nullptr);
    EXPECT_TRUE(shared.find(16385, 0) == nullptr);
    EXPECT_TRUE(shared.find(0, 0) == nullptr);
    munmap(host, kSharedPiece);
    close(fd);
}

TEST(d5_the_hosts_frame_is_read_where_it_lies_and_given_back_after) {
    const int fd = connection(kSharedPiece);
    SharedFrames shared;
    EXPECT_TRUE(shared.map(fd, 4096, 16384));
    auto* host = static_cast<uint8_t*>(
        mmap(nullptr, kSharedPiece, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    const std::vector<uint8_t> sound = pattern(3840, 4);
    std::memcpy(host + 64 + 4096, sound.data(), sound.size());
    // The stream as the host writes it: the frame's mark, then a small frame of its own.
    std::vector<uint8_t> stream;
    const uint32_t word0 = static_cast<uint32_t>(sound.size()) | dsa::device_ports::kInMemory;
    for (int i = 0; i < 4; ++i) stream.push_back(static_cast<uint8_t>(word0 >> (8 * i)));
    for (int i = 0; i < 8; ++i) stream.push_back(0);
    const uint8_t small[] = {4, 0, 0, 0, 'h', 'o', 's', 't'};
    stream.insert(stream.end(), small, small + sizeof(small));
    size_t at = 0;
    const auto readAll = [&](uint8_t* to, size_t size) {
        if (at + size > stream.size()) return false;
        std::memcpy(to, stream.data() + at, size);
        at += size;
        return true;
    };
    std::vector<uint8_t> scratch;
    const uint8_t* where = nullptr;
    uint64_t givenBackWhileRead = 1;
    size_t length = 0;
    const bool first = shared.read(readAll, 65536, scratch, [&](const uint8_t* bytes, size_t size) {
        where = bytes;
        length = size;
        givenBackWhileRead = word(host, 48);
    });
    EXPECT_TRUE(first);
    EXPECT_EQ(length, sound.size());
    // Not a copy: the bytes the host wrote, which it gets back only once they were used.
    EXPECT_TRUE(where == static_cast<const uint8_t*>(shared.find(sound.size(), 0)));
    EXPECT_EQ(givenBackWhileRead, 0u);
    EXPECT_EQ(word(host, 48), sound.size());
    std::vector<uint8_t> second;
    const bool next = shared.read(readAll, 65536, scratch, [&](const uint8_t* bytes, size_t size) {
        second.assign(bytes, bytes + size);
    });
    EXPECT_TRUE(next);
    const std::vector<uint8_t> said = {'h', 'o', 's', 't'};
    EXPECT_TRUE(second == said);
    // The stream ended.
    const bool more = shared.read(readAll, 65536, scratch, [](const uint8_t*, size_t) {});
    EXPECT_TRUE(!more);
    munmap(host, kSharedPiece);
    close(fd);
}

TEST(d5_a_socket_that_maps_nothing_leaves_every_frame_on_the_stream) {
    int pair[2];
    EXPECT_EQ(socketpair(AF_UNIX, SOCK_STREAM, 0, pair), 0);
    SharedFrames shared;
    EXPECT_TRUE(!shared.map(pair[0], 4096, 4096));
    uint8_t mark[kMarkLength];
    const std::vector<uint8_t> sound = pattern(5000, 3);
    EXPECT_TRUE(!shared.put(sound.data(), sound.size(), mark));
    EXPECT_TRUE(shared.find(10, 0) == nullptr);
    close(pair[0]);
    close(pair[1]);
}

int main() { return dsa::test::runAll(); }

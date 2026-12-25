// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The guest's Hyper-V socket stream, built from the patched gfxstream tree and run on the
// build machine over a socket pair in place of AF_VSOCK.

#include <sys/socket.h>
#include <unistd.h>

#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>

// The stream connects over AF_VSOCK, which a build machine may not have; the test hands it
// one end of a socket pair instead.
#define private public
#include "HvSocketStream.h"
#undef private

// The stream logs through liblog, which is not on the build machine.
extern "C" int __android_log_print(int, const char*, const char*, ...) { return 0; }

static int failures = 0;

#define EXPECT(cond)                                                     \
    do {                                                                 \
        if (!(cond)) {                                                   \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                  \
        }                                                                \
    } while (0)

static void pr3_reading_nothing_succeeds() {
    // A reply can carry an empty array (no descriptor pool IDs, no data). The Vulkan
    // encoder reads it back with a length of zero and aborts the app when the stream
    // returns null, as it did on the machine: "FATAL: Could not read back 0 bytes".
    int pair[2];
    EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    HvSocketStream stream(64);
    stream.fd_ = pair[0];

    unsigned char buffer[4] = {};
    EXPECT(stream.readFully(buffer, 0) != nullptr);
    EXPECT(stream.readFully(nullptr, 0) != nullptr);
    EXPECT(stream.readback(buffer, 0) != nullptr);

    // And the stream is still in step afterwards.
    EXPECT(write(pair[1], "abcd", 4) == 4);
    EXPECT(stream.readFully(buffer, 4) == buffer);
    EXPECT(std::memcmp(buffer, "abcd", 4) == 0);
    close(pair[1]);
}

static void pr3_a_closed_connection_is_a_failed_read() {
    int pair[2];
    EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    HvSocketStream stream(64);
    stream.fd_ = pair[0];
    close(pair[1]);

    unsigned char buffer[4] = {};
    EXPECT(stream.readFully(buffer, 4) == nullptr);
}

// Whether the socket itself still holds something, so a read would need the kernel for it.
static bool socket_holds_bytes(int fd) {
    char byte;
    return recv(fd, &byte, 1, MSG_PEEK | MSG_DONTWAIT) == 1;
}

static bool reads(HvSocketStream& stream, const std::string& expected) {
    std::string got(expected.size(), '\0');
    return stream.readFully(&got[0], got.size()) != nullptr && got == expected;
}

static void nfr4_a_waiting_reply_comes_with_its_first_field() {
    int pair[2];
    EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    HvSocketStream stream(64);
    stream.fd_ = pair[0];

    EXPECT(write(pair[1], "handle01rslt", 12) == 12);
    EXPECT(reads(stream, "handle01"));
    EXPECT(!socket_holds_bytes(pair[0]));
    EXPECT(reads(stream, "rslt"));

    // The next reply starts clean.
    EXPECT(write(pair[1], "abcd", 4) == 4);
    EXPECT(reads(stream, "abcd"));
    close(pair[1]);
}

static void pr3_a_reply_split_anywhere_is_read_whole() {
    const std::string reply = "handle01rslt" + std::string(400, 'x') + "tail";
    for (size_t split = 0; split <= reply.size(); ++split) {
        int pair[2];
        EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
        HvSocketStream stream(64);
        stream.fd_ = pair[0];
        EXPECT(write(pair[1], reply.data(), split) == static_cast<ssize_t>(split));
        // The rest comes while the reader may already wait for it.
        std::thread rest([&] {
            const size_t left = reply.size() - split;
            EXPECT(write(pair[1], reply.data() + split, left) == static_cast<ssize_t>(left));
        });
        EXPECT(reads(stream, "handle01"));
        EXPECT(reads(stream, "rslt"));
        EXPECT(reads(stream, std::string(400, 'x')));
        EXPECT(reads(stream, "tail"));
        rest.join();
        close(pair[1]);
    }
}

static void pr3_a_read_takes_what_was_kept_and_then_the_rest() {
    int pair[2];
    EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    HvSocketStream stream(64);
    stream.fd_ = pair[0];

    EXPECT(write(pair[1], "abcdef", 6) == 6);
    EXPECT(reads(stream, "abcd"));
    EXPECT(write(pair[1], "ghijkl", 6) == 6);
    EXPECT(reads(stream, "efgh"));

    // A read of whatever is there gives what was kept, and does not wait for more.
    unsigned char buffer[16] = {};
    size_t size = sizeof(buffer);
    EXPECT(stream.read(buffer, &size) == buffer);
    EXPECT(size == 4 && std::memcmp(buffer, "ijkl", 4) == 0);
    close(pair[1]);
}

static void pr3_what_came_before_the_connection_closed_is_still_read() {
    int pair[2];
    EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    HvSocketStream stream(64);
    stream.fd_ = pair[0];

    EXPECT(write(pair[1], "abcdefghij", 10) == 10);
    close(pair[1]);
    EXPECT(reads(stream, "abcd"));
    EXPECT(reads(stream, "efgh"));
    // The last field was cut in the middle.
    EXPECT(!reads(stream, "ijkl"));
}

static void nfr5_the_end_of_a_connection_is_seen_without_waiting() {
    // The process pipe says so whether the renderer the process registered with still runs.
    // Nobody reads it, so nothing else would tell.
    HvSocketStream unconnected(64);
    EXPECT(unconnected.ended());

    int pair[2];
    EXPECT(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    HvSocketStream stream(64);
    stream.fd_ = pair[0];
    EXPECT(!stream.ended());
    // An answer that waits to be read is not the end.
    EXPECT(write(pair[1], "abcd", 4) == 4);
    EXPECT(!stream.ended());
    close(pair[1]);
    EXPECT(stream.ended());
}

int main() {
    pr3_reading_nothing_succeeds();
    pr3_a_closed_connection_is_a_failed_read();
    nfr4_a_waiting_reply_comes_with_its_first_field();
    pr3_a_reply_split_anywhere_is_read_whole();
    pr3_a_read_takes_what_was_kept_and_then_the_rest();
    pr3_what_came_before_the_connection_closed_is_still_read();
    nfr5_the_end_of_a_connection_is_seen_without_waiting();
    std::printf("%s\n", failures == 0 ? "ok" : "FAILED");
    return failures == 0 ? 0 : 1;
}

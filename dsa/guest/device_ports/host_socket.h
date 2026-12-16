// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The connected stream socket to one of the host's programs: sound, cameras, sensors, video
// decoding and the graphics renderer.
//
// Where the guest's kernel is a program of the host, it has a device for each, /dev/host-<name>,
// that gives such a socket. In a VM there is no such device, and the program listens on a vsock
// port.

#pragma once

#include <fcntl.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
// After sys/socket.h, which defines what it uses.
#include <linux/vm_sockets.h>
#include <unistd.h>

#include <cerrno>
#include <cstdint>
#include <string>

namespace dsa::device_ports {

// asm/hosted_link.h of the hosted kernel: HOSTED_LINK_CONNECT.
constexpr unsigned int kConnect = _IO('H', 0xd0);

// The socket from the device at `path`, or -1 with errno. ENOENT: there is no such device.
inline int connectToDevice(const char* path) {
    const int device = TEMP_FAILURE_RETRY(open(path, O_RDWR | O_CLOEXEC));
    if (device < 0) {
        return -1;
    }
    const int fd = TEMP_FAILURE_RETRY(ioctl(device, kConnect));
    const int error = errno;
    close(device);
    errno = error;
    return fd;
}

// The socket from the host's vsock port, or -1 with errno.
inline int connectToVsock(uint32_t port) {
    const int fd = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) {
        return -1;
    }
    sockaddr_vm address{};
    address.svm_family = AF_VSOCK;
    address.svm_cid = VMADDR_CID_HOST;
    address.svm_port = port;
    if (connect(fd, reinterpret_cast<const sockaddr*>(&address), sizeof(address)) != 0) {
        const int error = errno;
        close(fd);
        errno = error;
        return -1;
    }
    return fd;
}

// The socket to the host's program `name`, which listens on `port` where the guest is a VM, or
// -1 with errno.
inline int connectToHost(const char* name, uint32_t port) {
    const int fd = connectToDevice((std::string("/dev/host-") + name).c_str());
    return fd < 0 && errno == ENOENT ? connectToVsock(port) : fd;
}

}  // namespace dsa::device_ports

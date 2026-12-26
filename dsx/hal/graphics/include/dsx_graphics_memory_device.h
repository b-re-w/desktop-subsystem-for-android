// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The guest's side of the graphics memory the host shares (dsx_graphics_memory.h): the
// kernel's /dev/dsa_graphics_memory, through which a process maps the grants the renderer
// gives it, and only those.
//
// A process opens the device once for each renderer it meets. For each grant (offset, length,
// key) the renderer gave it, it binds the grant to its file, maps it, and uses the pages the
// renderer imported into Vulkan. When it frees the memory it unmaps the pages and releases the
// grant before it tells the renderer, so the renderer takes the granules back at once. A process
// that ends lets go of every grant it held when its file closes.
//
// The renderer comes and goes while a process lives: it rests while nothing is drawn. A file
// whose renderer went says that its memory has no length, and the device is opened again then.
// What was mapped before stays on the file it was mapped on until it is let go.

#pragma once

#include <cerrno>
#include <cstdint>
#include <map>
#include <memory>
#include <mutex>

#if defined(__linux__)
#include <fcntl.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#endif

namespace dsx {

struct GraphicsMemoryInfo {
    uint64_t length;
    uint64_t granule;
    uint64_t regionId;
    uint64_t ackBytes;
};

struct GraphicsMemoryGrantArg {
    uint64_t offset;
    uint64_t length;
    uint64_t key;
};

inline constexpr const char kGraphicsMemoryDevice[] = "/dev/dsa_graphics_memory";

#if defined(__linux__)
// The driver's ioctls (drivers/misc/dsa_graphics_memory.c).
inline constexpr unsigned long kGraphicsMemoryInfoIoctl = _IOR('D', 0x51, GraphicsMemoryInfo);
inline constexpr unsigned long kGraphicsMemoryBindIoctl = _IOW('D', 0x52, GraphicsMemoryGrantArg);
inline constexpr unsigned long kGraphicsMemoryReleaseIoctl = _IOW('D', 0x53, uint64_t);

// The kernel's calls, which a test on the build machine stands in for.
struct GraphicsMemoryCalls {
    int (*open)(const char* path) = [](const char* path) {
        return ::open(path, O_RDWR | O_CLOEXEC);
    };
    int (*close)(int fd) = [](int fd) { return ::close(fd); };
    int (*control)(int fd, unsigned long request, void* arg) = [](int fd, unsigned long request,
                                                                  void* arg) {
        return ::ioctl(fd, request, arg);
    };
    void* (*map)(int fd, uint64_t offset, uint64_t length) = [](int fd, uint64_t offset,
                                                                uint64_t length) {
        return ::mmap(nullptr, length, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                      static_cast<off_t>(offset));
    };
    int (*munmap)(void* at, size_t length) = [](void* at, size_t length) {
        return ::munmap(at, length);
    };
};

// The process's files of the device. Thread safe.
class GraphicsMemoryDevice {
   public:
    // The process's device once it was ever opened; null before that and where the guest has
    // none (an image or kernel without it, or a host that shares no graphics memory). With `why`
    // it asks whether the renderer that is there now shares memory, opening the device for it
    // if it has to, and says why when it does not: a new connection to the renderer asks so,
    // before it uses info(). Without, only a device never opened is tried.
    static GraphicsMemoryDevice* get(const char** why = nullptr) {
        // Never destroyed: threads that outlive the program's static objects may still use it.
        static GraphicsMemoryDevice* const device = new GraphicsMemoryDevice();
        return device->ask(why) ? device : nullptr;
    }

    explicit GraphicsMemoryDevice(const GraphicsMemoryCalls& calls = {}) : mCalls(calls) {}
    GraphicsMemoryDevice(const GraphicsMemoryDevice&) = delete;
    GraphicsMemoryDevice& operator=(const GraphicsMemoryDevice&) = delete;

    // get() of this object.
    bool ask(const char** why) {
        std::lock_guard<std::mutex> lock(mMutex);
        if (!why) {
            return mOpened || open() == nullptr;
        }
        // The kernel is asked each time: only it knows that a renderer went.
        *why = mFile && readInfo(*mFile) ? nullptr : open();
        return *why == nullptr;
    }

    // What the renderer asked for last shares.
    GraphicsMemoryInfo info() const {
        std::lock_guard<std::mutex> lock(mMutex);
        return mInfo;
    }

    // Binds and maps the grant. Null, with the grant left unbound, when the driver refuses it
    // (the key is not this grant's, another file holds it, or it has been revoked).
    uint8_t* map(uint64_t offset, uint64_t length, uint64_t key) {
        std::lock_guard<std::mutex> lock(mMutex);
        if (!mFile) return nullptr;
        GraphicsMemoryGrantArg grant{offset, length, key};
        if (mCalls.control(mFile->fd, kGraphicsMemoryBindIoctl, &grant) != 0) return nullptr;
        void* at = mCalls.map(mFile->fd, offset, length);
        if (at == MAP_FAILED) {
            uint64_t start = offset;
            mCalls.control(mFile->fd, kGraphicsMemoryReleaseIoctl, &start);
            return nullptr;
        }
        mMapped[static_cast<uint8_t*>(at)] = mFile;
        return static_cast<uint8_t*>(at);
    }

    // Unmaps the grant and lets the driver release it, before the renderer is told.
    void unmap(uint8_t* at, uint64_t offset, uint64_t length) {
        if (!at) return;
        std::shared_ptr<File> file;
        {
            // Taken out before it is unmapped: another thread's map() may be given the address.
            std::lock_guard<std::mutex> lock(mMutex);
            auto found = mMapped.find(at);
            if (found == mMapped.end()) return;
            file = std::move(found->second);
            mMapped.erase(found);
        }
        mCalls.munmap(at, length);
        uint64_t start = offset;
        mCalls.control(file->fd, kGraphicsMemoryReleaseIoctl, &start);
        // A former renderer's file closes with its last mapping.
    }

   private:
    // One opening of the device: the memory of the renderer that was there then.
    struct File {
        File(const GraphicsMemoryCalls& calls, int fd) : calls(calls), fd(fd) {}
        ~File() { calls.close(fd); }
        File(const File&) = delete;
        File& operator=(const File&) = delete;

        const GraphicsMemoryCalls calls;
        const int fd;
    };

    // Whether the file's renderer is there still, and what it shares.
    bool readInfo(const File& file) {
        GraphicsMemoryInfo info{};
        if (mCalls.control(file.fd, kGraphicsMemoryInfoIoctl, &info) != 0 || info.length == 0) {
            return false;
        }
        mInfo = info;
        return true;
    }

    const char* open() {
        // The last renderer's file goes first, once nothing is mapped on it.
        mFile.reset();
        const int fd = mCalls.open(kGraphicsMemoryDevice);
        if (fd < 0) {
            // Each refusal says what it means: the node is there whenever the guest's kernel has the driver.
            switch (errno) {
                case ENOENT:
                    return "the guest has no /dev/dsa_graphics_memory";
                case ENODEV:
                    return "/dev/dsa_graphics_memory could not be opened (No such device, errno "
                           "19): no renderer of the host shares memory now, or the kernel did "
                           "not find where the host's graphics memory is";
                case EACCES:
                    return "/dev/dsa_graphics_memory could not be opened (Permission denied, errno "
                           "13): SELinux or the node's mode refuses this process";
                default:
                    return "/dev/dsa_graphics_memory could not be opened";
            }
        }
        auto file = std::make_shared<File>(mCalls, fd);
        if (!readInfo(*file)) {
            return "the guest kernel shares no graphics memory with the host";
        }
        mFile = std::move(file);
        mOpened = true;
        return nullptr;
    }

    const GraphicsMemoryCalls mCalls;
    mutable std::mutex mMutex;
    // The file of the renderer asked for last; null when there was none.
    std::shared_ptr<File> mFile;
    bool mOpened = false;
    GraphicsMemoryInfo mInfo{};
    // Each mapping and the file its grant is bound to.
    std::map<uint8_t*, std::shared_ptr<File>> mMapped;
};
#else
// No such device off Linux: every allocation keeps its copy.
class GraphicsMemoryDevice {
   public:
    static GraphicsMemoryDevice* get(const char** why = nullptr) {
        if (why) *why = "the guest is not Linux";
        return nullptr;
    }
    GraphicsMemoryInfo info() const { return {}; }
    uint8_t* map(uint64_t, uint64_t, uint64_t) { return nullptr; }
    void unmap(uint8_t*, uint64_t, uint64_t) {}
};
#endif

}  // namespace dsx

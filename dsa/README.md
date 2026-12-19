# dsa

The project's code that has not moved yet lives under this folder. What only DSA needs moves
to `subsystems/dsa/`, which has a workspace of its own (`subsystems/dsa/Cargo.toml`); the guest
is there already. Each folder below is created by the
first change that puts real code in it.

The Rust crates form one workspace, `dsa/Cargo.toml`. Build and test them from this folder:

```
cargo test --workspace
```

| Folder | Language | What it holds | Status |
|---|---|---|---|
| `host/core/` | Rust | The platform-neutral host: sessions, the app registry, the lifecycle policy | in progress: the session start and stop, the guest's tasks, and which window each task and each frame goes to |
| `host/platform/windows/` | Rust, C++ | The Android VM, hvsocket, the Win32 and DirectComposition compositor, TSF, Start menu and notifications | in progress: the Android VM launcher (HCS), hvsocket, the DSA Window Manager and each app's own window program (one window per Android task, in a program named and drawn as the app, with its frames through Direct3D 11 and DirectComposition), and a WSL container launcher kept for a later second backend |
| `host/platform/linux/`, `host/platform/macos/` | | Other hosts | planned, not started |
| `graphics/` | C++ | Vulkan remoting on the host, starting from gfxstream | in progress: gfxstream over Hyper-V sockets, and the host renderer copying each task's frames into its window |
| `../subsystems/dsa/guest/` | Kotlin, C++, Rust | The agent (a system app), the hwcomposer, HAL clients, the image configuration | planned |
| `../subsystems/dsa/guest/agent/` | Kotlin | The agent, a platform-signed system app: makes the display freeform, reports app tasks to the host, launches and ends tasks on the host's request | in progress: built into the image; not yet checked on a booted guest |
| `../subsystems/dsa/guest/ext4/` | Rust | The layout of the guest's ext4 on disk, which the guest's daemon and the host both read | in use |
| `../subsystems/dsa/guest/transport/` | Rust | The guest side of the control channel, over vsock, for the guest's channel daemon | in progress |
| `../subsystems/dsa/guest/hwcomposer/` | C++ | The guest's composer HAL: groups the freeform display's layers by task, composes each task on the host GPU into its own host display, and tells the host which display carries which task | in progress: built and installed in the image; not yet run against the host compositor |
| `../subsystems/dsa/guest/channeld/` | Rust | The guest's control channel daemon: reads the boot's secret, connects to the host, passes the handshake, reconnects, and carries frames between the host and the agent and hwcomposer, which reach it over binder | in progress: runs in the image, holds the connection and serves the binder interface; the agent and the hwcomposer that call it are not in the image yet |
| `../subsystems/dsa/guest/aidl/` | AIDL | The stable binder interface (`io.github.thisisthepy.dsa.channel`) the agent and the hwcomposer reach the channel daemon through | in progress: version 1, not frozen |
| `kernel/` | config, shell | The guest kernel configuration, with binder built in, and its build | planned |

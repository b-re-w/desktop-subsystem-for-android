//! A guest process as a host process.
//!
//! Every process of the guest is one host process. It holds the process's compartment and runs
//! the guest's code there; whatever the code needs from the kernel leaves the compartment and
//! goes to the kernel's process, which decides, and the guest process carries the decision
//! out. The host sees an ordinary process: its memory, its processor time and its name are
//! the guest process's own.
//!
//! - [`awake`]: the time the computer was awake, which a guest's time follows.
//! - [`contain`]: the host's container that the kernel's process and the guest processes run in.
//! - [`crash`]: how a program of the guest's that ends wrongly waits until its starter wrote down
//!   what it was doing.
//! - [`devices`]: the guest's sound, video codecs, cameras and sensors, which the kernel's
//!   process serves through the host's own interfaces.
//! - [`follower`]: what the host programs that follow a guest share: the wait for the service
//!   to be reachable again, the connection that runs both ways, and their threads.
//! - [`guest`]: what runs inside the host process of a guest process.
//! - [`memory_views`]: where a process of a guest shows memory other processes of it share, as
//!   the host's service hears it when it counts the user's memory.
//! - `guests`: the guest's processes as the host of the guest's kernel runs them: what
//!   answers the kernel's calls with host processes, over what each host does to start and
//!   reach one.
//! - [`hypervisor`]: whether this computer lets a program run a guest's code, asked before a start.
//! - [`kernel`]: how the kernel's process starts such a process and reaches it.
//! - [`last_lines`]: the last lines the guest's programs wrote, which outlive the kernel's
//!   process.
//! - [`layout`]: where everything of a guest process's host process is among the host's own
//!   pages of the process, on a host whose guest processes run with no compartment.
//! - [`orders`]: what the service that started the kernel has it do while it runs.
//! - [`priority`]: how the host treats the kernel's process and each guest process beside its other
//!   programs, by what the process is to the user.
//! - [`programs`]: the kernel's program and the program of a guest process, as a subsystem
//!   ships them under its own names.
//! - [`link_listener`]: the place where a program of the host answers the guest.
//! - `registers`: a guest thread's registers on the processor this is built for, as the kernel
//!   keeps them and as its compartment does.
//! - [`session`]: a guest's session as the host sees it: its states and the rules that move it
//!   from one to the next.
//! - [`sign`]: the user's sign-in for a proxy that asks for it, made beside the container.
//! - [`Start`]: what the kernel's process hands a guest process when it starts it.
//! - [`tie`]: a guest process's life, tied to the kernel's process.

pub mod awake;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "clock.linux.rs"]
mod clock;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod contain;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
// No guest runs on this host yet, so only the starter's side is used there.
#[cfg_attr(
    all(target_os = "linux", not(target_arch = "x86_64")),
    allow(dead_code)
)]
pub mod crash;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    target_os = "linux",
    target_os = "macos"
))]
pub mod devices;
pub mod follower;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    target_os = "linux",
    all(target_os = "macos", target_arch = "aarch64")
))]
pub mod guest;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub mod guests;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod hypervisor;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod kernel;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod kernel_main;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod last_lines;
pub mod layout;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    target_os = "linux",
    target_os = "macos"
))]
pub mod link_listener;
pub mod memory_views;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod names;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod orders;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod priority;
pub mod programs;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod proxy;
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
#[path = "registers_x86_64.rs"]
mod registers;
#[cfg(all(any(windows, target_os = "macos"), target_arch = "aarch64"))]
#[path = "registers_aarch64.rs"]
mod registers;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "service_pipe.mingw.rs"]
mod service_pipe;
pub mod session;
#[cfg(windows)]
pub mod sign;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod socket;
mod start;
#[cfg(any(windows, target_os = "macos"))]
pub mod tie;

pub use start::Start;

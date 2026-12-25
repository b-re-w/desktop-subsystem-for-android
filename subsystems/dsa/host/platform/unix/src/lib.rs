//! The local API over Unix sockets, shared by the Linux and macOS hosts.
//!
//! The server binds a socket file whose permissions decide who may connect at all, and
//! reads each client's user ID from the kernel (`SO_PEERCRED` on Linux, `getpeereid` on
//! macOS), so it never trusts a user named in a message.
//!
//! [`raw_disk`] (the user's Android disk as a raw file) and [`vhdx`] (the image's VHDX disks
//! read into raw disk images) are the VM structure's, in `dsa-host-vm`; they are re-exported
//! here under their old names.
//!
//! `users` (on Linux) is the users the service acts for: their accounts, and running programs
//! and making files as them. The Linux host and its VM crate both use it.
//!
//! [`paths`] says where a Unix host keeps its files, and [`device_socket`] is where the service
//! hands the guest's device connections to the user's device lender.
//!
//! [`fd_frames`] is the connection between the window manager and its graphics renderer
//! process, whose frames can carry file descriptors, and [`renderer_launch`] starts that
//! process.
//!
//! [`shared_region`] is memory the host shares with its Android VM and its window manager, the
//! region printed documents go through.
//!
//! [`fetch`] downloads the image updates through `curl`.
//!
//! [`programs`] finds the programs the service starts.
//!
//! [`https_get`] is the HTTPS fetch, through `curl`, that the passkey check reads a website's
//! Digital Asset Links with: certificate checked, no redirect followed. [`backup_folder`]
//! keeps the user's backup folder to its owner alone.
//!
//! [`dns_resolver`] is the system's resolver (`getaddrinfo` and `res_query`), which answers
//! the guest's DNS queries.
//!
//! [`kernel_link`] is where a program of the host serves a guest whose kernel is a program of this
//! host, and takes that kernel's connections alone, and [`kernel_process`] starts and stops that
//! kernel. [`user_link`] is the same for the user's other
//! programs, and over it [`graphics_memory_link`] is where the renderer takes the graphics memory
//! that kernel lends, and [`print_documents_link`] where the print dialog's program takes the
//! memory of each printed document.
//!
//! `volume_watch` (on macOS) says when the volume of the user's Android data changed.
//!
//! [`socket_starts`] tells a client of the local API when the service begins listening, by the
//! socket appearing in its folder.
//!
//! [`user_languages`] reads the languages a user's Android starts in, as that user.

pub mod backup_folder;
#[cfg(unix)]
pub mod device_socket;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use dsx_hal::dns::host as dns_resolver;
#[cfg(unix)]
pub mod fd_frames;
pub mod fetch;
#[cfg(unix)]
pub mod graphics_memory_link;
pub mod https_get;
#[cfg(unix)]
pub mod kernel_link;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod kernel_process;
pub mod paths;
#[cfg(unix)]
pub mod print_documents_link;
#[cfg(unix)]
pub mod process;
pub mod programs;
pub use dsa_host_vm::raw_disk;
#[cfg(unix)]
pub mod renderer_launch;
pub mod shared_region;
#[cfg(unix)]
pub mod signals;
#[cfg(unix)]
pub mod socket;
#[cfg(unix)]
pub mod socket_starts;
#[cfg(unix)]
pub mod stack_tray;
pub mod user_languages;
#[cfg(unix)]
pub mod user_link;
#[cfg(target_os = "linux")]
pub mod users;
#[cfg(target_os = "macos")]
pub mod volume_watch;
pub use dsa_host_vm::vhdx_to_raw as vhdx;
#[cfg(unix)]
pub mod wake;

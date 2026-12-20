//! The VM structure on Windows: the user's Android in its own lightweight VM, made through the
//! Host Compute Service ([`hcs`], [`vm`], [`android_vm`]), with its network ([`hcn`],
//! [`network`]), its graphics memory device and regions ([`graphics_device`],
//! [`graphics_region`], [`picture_region`], [`print_section`]), its disks ([`user_disk`],
//! [`pmem_disk`], [`disk_return`], [`locked_disk`]), its Hyper-V sockets ([`hvsocket`],
//! [`hvsocket_registration`]), its console ([`console_pipe`]) and its processes' working set
//! and priority ([`vm_working_set`], [`guest_performance`]).
//!
//! The Windows host (`dsa-host-windows`) depends on this crate and re-exports each module under
//! its old name; this crate never depends on the host. What both use is in
//! `dsa-host-windows-base`, and what only the host knows (how to read the computer's
//! virtualization, how to find a VM's processes) it hands in.

// The helpers the Windows host shares with this crate, under the names the code uses.
// Off Windows only the plain parts of the modules are built, and they use fewer of them.
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use dsa_host_windows_base::{
    background_thread, com_security, console_log, guest_address, guid, paths, power, vm_listener,
    VERSION,
};
#[cfg(windows)]
pub(crate) use dsa_host_windows_base::{folder_access, pipe, sparse_file, stop_event};
#[cfg(windows)]
pub(crate) use dsx_base::windows_build;
#[cfg(windows)]
pub(crate) use dsx_files::safe_fs;

#[cfg(windows)]
pub mod android_disk;
#[cfg(windows)]
pub mod android_vm;
pub mod compute_id;
#[cfg(windows)]
pub mod console_pipe;
#[cfg(windows)]
pub mod disk_return;
#[cfg(windows)]
pub mod graphics_device;
pub mod graphics_region;
pub mod guest_performance;
#[cfg(windows)]
pub mod hcn;
#[cfg(windows)]
pub mod hcs;
#[cfg(windows)]
pub mod hvsocket;
#[cfg(windows)]
pub mod hvsocket_registration;
#[cfg(windows)]
pub mod locked_disk;
pub mod network;
pub mod picture_region;
pub mod pmem_disk;
pub mod print_section;
#[cfg(windows)]
pub mod user_disk;
pub mod vm;
pub mod vm_exit;
#[cfg(windows)]
pub mod vm_working_set;

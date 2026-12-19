//! What only the VM structure needs, on every host: the code that runs a user's Android in its
//! own lightweight VM, which the structure where the guest's kernel is a program of the host
//! has no use for. The host core (`dsa-host-core`) knows nothing of it; each platform's VM
//! code calls it, and hands the session what it needs through the core's traits.
//!
//! - [`boot`]: what a host decides before it starts a user's Android: which image, whether
//!   the user's disk holds that image's Android, and how much memory the VM gets.
//! - [`bootconfig`]: the kernel bootconfig that carries each boot's secret to the guest.
//! - [`boot_files`]: how long the files of one boot (a copy of the kernel, the initrd with the
//!   boot's secret) stay on the host's disk.
//! - [`idle_vm_trim`]: emptying the working set of a VM that has no app window open each time
//!   its guest settles (into Doze, after giving memory back, when a wake in Doze ends, when
//!   frozen), so what the idle guest does not touch leaves the host's RAM.
//! - [`vm_memory`]: what the VM boots with, what it may grow to, and how it grows and shrinks
//!   while it runs (the session's `GuestMemoryGrowth`).
//! - [`disk`]: each user's Android disk and the pstore disk, kept up to date with the image,
//!   and the disk file kept to what Android uses.
//! - [`vhdx`]: the disks inside the image's dynamic VHDX files.
//! - [`vhdx_to_raw`] and [`raw_disk`]: the raw copies of those disks that crosvm and Apple's
//!   Virtualization framework attach, and the user's disk as a raw file on those hosts.
//! - [`direct_mapped`] and [`direct_mapped_disk`]: the system disk the guest maps in place
//!   instead of reading it into its page cache.
//! - [`verified_boot`]: checking the image's signed disks before a VM boots them.

pub mod boot;
pub mod boot_files;
pub mod bootconfig;
pub mod direct_mapped;
pub mod direct_mapped_disk;
pub mod disk;
pub mod idle_vm_trim;
pub mod raw_disk;
pub mod verified_boot;
pub mod vhdx;
pub mod vhdx_to_raw;
pub mod vm_memory;

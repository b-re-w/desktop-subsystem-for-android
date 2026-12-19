//! What only the VM structure needs, on every host: the code that runs a user's Android in its
//! own lightweight VM, which the structure where the guest's kernel is a program of the host
//! has no use for. The host core (`dsa-host-core`) knows nothing of it; each platform's VM
//! code calls it.
//!
//! - [`boot`]: what a host decides before it starts a user's Android: which image, whether
//!   the user's disk holds that image's Android, and how much memory the VM gets.
//! - [`bootconfig`]: the kernel bootconfig that carries each boot's secret to the guest.
//! - [`boot_files`]: how long the files of one boot (a copy of the kernel, the initrd with the
//!   boot's secret) stay on the host's disk.
//! - [`idle_vm_trim`]: emptying the working set of a VM that has no app window open each time
//!   its guest settles (into Doze, after giving memory back, when a wake in Doze ends, when
//!   frozen), so what the idle guest does not touch leaves the host's RAM.

pub mod boot;
pub mod boot_files;
pub mod bootconfig;
pub mod idle_vm_trim;

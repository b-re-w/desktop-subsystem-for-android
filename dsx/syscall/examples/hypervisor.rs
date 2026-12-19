//! Whether this computer can make compartments: its hypervisor is there and this program may
//! use it. It says so and ends with 0, or says why not and ends with 1.
//!
//!   cargo run -p dsx-syscall --example hypervisor
//!
//! A CI job runs a guest process only where this ends with 0: the hosted runners for ARM64
//! have no hypervisor, and there the job passes over what needs one, as the tests do.

#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn main() {
    if dsx_syscall::Compartment::available() {
        println!("this computer's hypervisor makes compartments");
    } else {
        println!("this computer's hypervisor is not there for this program");
        std::process::exit(1);
    }
}

#[cfg(not(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn main() {
    println!("this host makes no compartments");
    std::process::exit(1);
}

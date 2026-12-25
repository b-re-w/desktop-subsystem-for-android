//! Gives `dsa-kernel` and `dsa-process` their names, versions and icons, and links
//! `dsa-process` as the shared core links the program of a guest process
//! (link_guest_program.rs).

use dsa_exe_resources::{embed, names};

const ICON: &str = "../platform/windows/installer/setup-ui/assets/logo.ico";

include!("../../../../dsx/process/link_guest_program.rs");

fn main() {
    println!("cargo:rerun-if-changed=../../../../dsx/process/link_guest_program.rs");
    link_guest_program("dsa-process");
    embed(
        "dsa-kernel",
        names::KERNEL,
        Some(&names::KERNEL_NAMES),
        ICON,
    );
    embed(
        "dsa-process",
        names::PROCESS,
        Some(&names::PROCESS_NAMES),
        ICON,
    );
}

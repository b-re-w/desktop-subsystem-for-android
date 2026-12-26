//! Gives `dsa-kernel`, `dsa-process` and `dsa-notice` their names, versions and icons, and links
//! `dsa-process` as the shared core links the program of a guest process
//! (link_guest_program.rs).

use dsa_exe_resources::{
    build_version, embed, embed_with, mui, names, PROCESS_BY_APP, PROCESS_KEPT,
};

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
        "dsa-notice",
        names::NOTICE,
        Some(&names::NOTICE_NAMES),
        ICON,
    );
    // The processes of an app run from a name of their own for this file, and show the name and the
    // icon in a file of resources beside it.
    embed_with(
        "dsa-process",
        names::PROCESS,
        Some(&names::PROCESS_NAMES),
        ICON,
        vec![mui::program_config(
            "dsa-process",
            &build_version(),
            &PROCESS_BY_APP,
            &PROCESS_KEPT,
        )],
    );
}

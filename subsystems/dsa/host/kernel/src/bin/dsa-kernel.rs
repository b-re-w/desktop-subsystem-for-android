//! Android's kernel as a program of this computer: it enters the kernel's image and runs each of
//! Android's processes as `dsa-process`.

fn main() {
    let program = dsx_process::programs::Kernel {
        name: "dsa-kernel",
        // The release this program belongs to, which the installer build sets.
        version: option_env!("DSA_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
        guest_program: "dsa-process",
    };
    // Has the image say each step of Android's start in the kernel's messages (dsa-trace.rc).
    dsx_process::programs::kernel_with(&program, "androidboot.hardware.dsa_boot_trace=1")
}

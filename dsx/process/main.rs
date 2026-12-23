//! The host process of one guest process.
//!
//! On Linux it is built static and position-independent, as it moves itself where the guest's
//! kernel sets aside the host's pages of the process:
//! `cargo rustc --bin dsx-process-host -- -C target-feature=+crt-static`.

fn main() {
    #[cfg(any(
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    std::process::exit(dsx_process::guest::main(std::io::stdin().lock()));
    #[cfg(not(any(
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        eprintln!("this host runs a guest process without a host process of its own");
        std::process::exit(1);
    }
}

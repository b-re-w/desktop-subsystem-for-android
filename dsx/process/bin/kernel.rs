//! The kernel's process, for this package's own tests: it enters a kernel image and runs the
//! guest's processes as `dsx-process-host`, which it finds beside itself. A subsystem ships its
//! own under its own name, around the same [`dsx_process::programs::kernel`].

fn main() -> std::process::ExitCode {
    dsx_process::programs::kernel(&dsx_process::programs::Kernel {
        name: "dsx-process-kernel",
        version: env!("CARGO_PKG_VERSION"),
        guest_program: "dsx-process-host",
    })
}

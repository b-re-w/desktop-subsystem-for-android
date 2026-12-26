//! The host process of one of Android's processes, which `dsa-kernel` starts.

dsx_process::guest_heap!();

fn main() {
    std::process::exit(dsx_process::programs::guest());
}

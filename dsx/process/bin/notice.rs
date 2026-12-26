//! What Windows starts before a guest process is ended, for this package's own tests. A subsystem ships its
//! own under its own name, around the same [`dsx_process::programs::notice`].
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    dsx_process::programs::notice();
}

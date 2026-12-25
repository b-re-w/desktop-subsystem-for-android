//! Android's whole file tree, shown to the host's programs by path: `dsa-channeld
//! --guest-files`, which init starts once Android has booted.
//!
//! It reaches the host's program for the guest's files through the kernel's device for it,
//! and answers it until the connection ends. The host ends it when Android comes to rest with
//! nothing of it open, and has init start it again ([`PROPERTY`]) when a program of the host asks
//! for a file. It runs as
//! Android's `media_rw` user, the owner of the shared storage, in a domain of its own
//! (`files.cil`). So what the host may do is what that user may: the system is read and not
//! changed, apps' data does not open, and the shared storage is read and written, and what the
//! host saves there belongs where Android's own files do.

use dsx_files::guest_view::Places;

/// The property the daemon changes each time the host waits for the server, which has init start
/// it (`dsa-channeld.rc`). `files.cil` gives it its type.
pub const PROPERTY: &str = "vendor.dsa.file_server";

/// The shared storage, as its owner reaches it. `/sdcard` is a link into the storage as the
/// apps see it, which only they open, so its name stands for this folder.
pub const STORAGE: &str = "/data/media/0";

/// What the host sees: the whole tree from the top, with `sdcard` the shared storage.
pub fn places() -> Places {
    Places {
        root: "/".into(),
        instead: vec![("sdcard".into(), STORAGE.into())],
    }
}

/// Serves the host until the connection ends. Returns the exit status.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn run(say: &dyn Fn(&str)) -> i32 {
    use std::os::unix::net::UnixStream;

    // What the host makes gets the modes it asks for (the storage's own: its owner and group
    // read and write), not init's stricter mask for services.
    // SAFETY: no pointers; it only sets this process's mask.
    unsafe { libc::umask(0o007) };
    match dsa_guest_transport::host::link("files") {
        Ok(Some(link)) => match dsx_files::guest_view::serve(UnixStream::from(link), places()) {
            Ok(()) => 0,
            Err(why) => {
                say(&format!("the host's view of Android's files ended: {why}"));
                1
            }
        },
        Ok(None) => {
            say("this kernel has no device for the host's view of Android's files");
            0
        }
        Err(why) => {
            say(&format!(
                "the host's program for Android's files does not answer: {why}"
            ));
            1
        }
    }
}

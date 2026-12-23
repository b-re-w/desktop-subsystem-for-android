//! Waiting for a child process on a Unix host.

use std::io::{Error, ErrorKind};
use std::process::Child;

/// What names `child` for [`until_ended`].
pub(super) fn running(child: &Child) -> libc::id_t {
    child.id() as libc::id_t
}

/// Returns once the process that [`running`] named has ended. The host keeps its number until this
/// process, its parent, waits for it as usual.
pub(super) fn until_ended(child: libc::id_t) {
    loop {
        // SAFETY: a zeroed siginfo is valid, and the call only fills it.
        let ended = unsafe {
            let mut about: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                child,
                &mut about,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if ended == 0 || Error::last_os_error().kind() != ErrorKind::Interrupted {
            return;
        }
    }
}

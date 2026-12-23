//! Whether the host has more memory to give, and which of its errors say that it has not.
//!
//! A host that promises memory before it is used (Windows, whose promise is a commit) refuses a
//! promise it could not keep. That is no fault of who asked: the guest's kernel frees memory or
//! ends a program, and asks again. The other hosts promise more than they have and answer a touch
//! instead, so here nothing of theirs is a refusal.

#[cfg_attr(windows, path = "refusal.mingw.rs")]
#[cfg_attr(not(windows), path = "refusal.posix.rs")]
mod host;

/// Whether the host would promise `len` bytes more now. It is asked by having it promise them and
/// letting go of them at once, so what the host can still grow by (its page file) counts, and so
/// does a limit that somebody else set for this process.
pub fn has_room(len: u64) -> bool {
    host::has_room(len)
}

/// Whether `why` says that the host has no more memory to promise now.
pub fn is_refusal(why: &std::io::Error) -> bool {
    host::is_refusal(why)
}

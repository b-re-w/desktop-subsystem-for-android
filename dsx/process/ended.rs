//! The code a process ends with, and whether it ended itself or the host ended it, from that code.
//! A process that the host ends says nothing, so whoever waited for it says it.

#[cfg_attr(windows, path = "ended.mingw.rs")]
#[cfg_attr(unix, path = "ended.posix.rs")]
pub(crate) mod host;

/// Ends this process with `code`, as whoever started it is to see it: all of it where the host
/// keeps all of a process's code, and its lowest byte where the host keeps only that.
pub fn end(code: u32) -> ! {
    host::end(code)
}

/// Ends this process at once with `code`: that of a guest process, with nothing of the kernel's work left in
/// it, or another whose file has the same name. Nothing that would run at its end is there. A host that asks
/// somebody else about each end of a program that is watched does not ask about this one.
pub fn now(code: i32) -> ! {
    host::now(code)
}

/// What the host ended a process with that left `code`. `None` for one that ended itself.
pub fn by_the_host(code: u32) -> Option<String> {
    host::by_the_host(code)
}

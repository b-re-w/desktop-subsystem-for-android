//! Whether a process ended itself or the host ended it, from the code it left. A process that the
//! host ends says nothing, so whoever waited for it says it.

#[cfg_attr(windows, path = "ended.mingw.rs")]
#[cfg_attr(unix, path = "ended.posix.rs")]
mod host;

/// What the host ended a process with that left `code`. `None` for one that ended itself.
pub fn by_the_host(code: u32) -> Option<String> {
    host::by_the_host(code)
}

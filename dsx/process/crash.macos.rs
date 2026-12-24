//! A program that ends wrongly on macOS: the system itself writes a report of one that ends by a
//! signal, with every thread's stack, into the user's own folder, and keeps few. So the program
//! only says the code it means and ends that way. Nothing waits.

use std::ffi::c_int;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::sync::atomic::{AtomicBool, Ordering};

use super::Fallen;
use crate::contain::Contained;

pub(super) const DUMP: Option<&str> = None;
pub(super) const REPORTS: Option<&str> = Some("Library/Logs/DiagnosticReports");

/// Whether this is the process of a guest process whose kernel's process is watched.
static GUEST: AtomicBool = AtomicBool::new(false);

/// The system hears of a fault by itself.
pub(super) fn follow() {}

/// A guest process says nothing on the console, and needs no word.
pub(super) fn for_guests(_word: &'static str) -> &'static str {
    "1"
}

pub(super) fn follow_kernel(_given: &[u8]) {
    GUEST.store(true, Ordering::Relaxed);
}

pub(super) fn fall_unsaid() {
    if GUEST.load(Ordering::Relaxed) {
        std::process::abort();
    }
}

pub(super) fn thread() -> u32 {
    0
}

pub(super) fn print(line: &[u8]) {
    // SAFETY: the bytes live for the call.
    unsafe { libc::write(1 as c_int, line.as_ptr().cast(), line.len()) };
}

pub(super) fn wait(_code: u32) {
    std::process::abort()
}

pub(super) fn dump(_: &Fallen, _: &Contained, _: &File) -> Result<()> {
    Err(Error::new(
        ErrorKind::Unsupported,
        "the system writes the report",
    ))
}

/// It ended itself.
pub(super) fn end(_: &Fallen, _: &Contained) -> Result<()> {
    Ok(())
}

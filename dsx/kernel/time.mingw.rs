//! The host's clock on Windows: the time since this process first read it. A guest process
//! reads no clock of the host itself there, so the kernel's clock only has to go on evenly.

use std::sync::OnceLock;
use std::time::Instant;

/// Nanoseconds since this process first asked.
pub(super) fn monotonic() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

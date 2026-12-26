//! What the host process of one of Android's processes loads as it starts.
#![cfg(windows)]

#[path = "../../../../../dsx/process/tests/at_start/mod.rs"]
mod at_start;

#[test]
fn nfr1_an_android_process_starts_with_the_libraries_that_every_one_needs_alone() {
    at_start::check(env!("CARGO_BIN_EXE_dsa-process"));
}

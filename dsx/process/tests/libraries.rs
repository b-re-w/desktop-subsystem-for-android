//! What the program of a guest process loads as it starts.
#![cfg(windows)]

mod at_start;

#[test]
fn nfr1_a_guest_process_starts_with_the_libraries_that_every_one_needs_alone() {
    at_start::check(env!("CARGO_BIN_EXE_dsx-process-host"));
}

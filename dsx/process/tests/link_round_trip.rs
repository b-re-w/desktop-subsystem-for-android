// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! What a frame there and back over a link costs, for comparing two versions of the pipe or
//! socket under it. It only measures, so it runs when it is asked for:
//!
//! ```text
//! cargo test --release -p dsx-process --test link_round_trip -- --ignored --nocapture
//! ```
#![cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    target_os = "linux",
    target_os = "macos"
))]

use dsx_process::link_listener::{connect, Carries, LinkListener};
use dsx_transport::Listener;
use std::time::Instant;

/// A message as most of them are, and one as large as the room a pipe keeps.
const SIZES: [usize; 2] = [64, 64 * 1024];
const TRIPS: usize = 20_000;

#[test]
#[ignore = "it measures, and checks nothing about time"]
fn x_fr29_a_frame_there_and_back_over_a_link() {
    let id = std::process::id();
    let place = if cfg!(windows) {
        format!(r"\\.\pipe\dsx-round-trip-{id}")
    } else {
        let place = std::env::temp_dir().join(format!("dsx-round-trip-{id}"));
        place.display().to_string()
    };
    let mut listener = LinkListener::bind(&place, Carries::Frames, None).unwrap();
    let mut ours = connect(&place).unwrap();
    let mut theirs = listener.accept(None).unwrap();
    let echo = std::thread::spawn(move || {
        while let Ok(frame) = theirs.recv(None) {
            if theirs.send(&frame).is_err() {
                return;
            }
        }
    });
    for size in SIZES {
        let frame = vec![7u8; size];
        let mut took = Vec::with_capacity(TRIPS);
        for _ in 0..TRIPS {
            let begun = Instant::now();
            ours.send(&frame).unwrap();
            let back = ours.recv(None).unwrap();
            took.push(begun.elapsed());
            assert_eq!(back.len(), size);
        }
        took.sort_unstable();
        println!(
            "{size} bytes: median {:?}, 99 of 100 within {:?}",
            took[TRIPS / 2],
            took[TRIPS / 100 * 99]
        );
    }
    drop(ours);
    echo.join().unwrap();
}

//! Two kernels that start at the same time, as those of two users of one service do, or two of
//! one user's: neither keeps the other from starting.
#![cfg(windows)]

use dsx_process::contain::Container;
use std::io::Result;
use std::sync::Barrier;

/// Set for the runs of the test's program that are inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_AT_ONCE";
const ENDS: &str = "fr52_a_container_opened_by_many_at_once_is_there_for_each";

/// Each that opens the container may start a program in it at once: it is there as a whole.
#[test]
fn fr52_a_container_opened_by_many_at_once_is_there_for_each() {
    if std::env::var_os(INSIDE).is_some() {
        return;
    }
    let program = std::env::current_exe().unwrap();
    let programs = program.parent().unwrap();
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(INSIDE, "1");
    for turn in 0..10 {
        let name = format!("dsx.test.once.{}.{turn}", std::process::id());
        let together = Barrier::new(8);
        let run = || -> Result<u32> {
            together.wait();
            let container = Container::open(&name)?;
            container.admit(programs)?;
            container.start(&program, &["--exact", ENDS])?.wait()
        };
        let ended: Vec<Result<u32>> = std::thread::scope(|threads| {
            let runs: Vec<_> = (0..8).map(|_| threads.spawn(run)).collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        Container::open(&name).unwrap().dismiss(programs).unwrap();
        Container::remove(&name).unwrap();
        for run in ended {
            assert_eq!(run.unwrap(), 0);
        }
    }
}

//! The files that the queued changes of an address space name, which come to its process beside the
//! queue.
#![cfg(any(windows, unix))]

use dsx_memory::{Access, Change, Changes, Pool, PAGE};
use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

/// A page of the file `file`.
fn shown(file: u32) -> Change {
    Change::MapFile {
        guest: u64::from(file + 1) * PAGE,
        pages: 1,
        file,
        at: 0,
        access: Access::READ_WRITE,
    }
}

/// The kernel's side sends a file and queues the change that names it at any moment, also just as
/// the process took the files that were there. A process that applied that change without the file
/// would be ended.
#[test]
fn fr49_a_change_that_names_a_file_is_applied_once_the_file_is_there() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let queue = Changes::new(pool, 0, 1);
    // What was sent and not taken, and what the process has.
    let mut sent = VecDeque::from([0]);
    let mut had = BTreeSet::new();
    assert!(queue.push(shown(0)));

    let mut pass = |then: Option<u32>| {
        queue.apply_with_files(
            &mut had,
            |had| {
                had.extend(sent.drain(..));
                // This one comes right after the process looked.
                if let Some(file) = then {
                    sent.push_back(file);
                    assert!(queue.push(shown(file)));
                }
                Ok(())
            },
            |had, taken| {
                taken
                    .map(|change| match change {
                        Change::MapFile { file, .. } if had.contains(&file) => Ok(file),
                        other => Err(other),
                    })
                    .collect::<Result<Vec<u32>, Change>>()
            },
        )
    };
    assert_eq!(pass(Some(1)), Ok(vec![0]));
    assert_eq!(pass(None), Ok(vec![1]));
    assert_eq!(pass(None), Ok(vec![]));
    assert_eq!(queue.applied(), 2);
}

//! How many processors the kernel has, and where each runs among the host's groups.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_kernel::processors::{count, group_of, groups, place_of, Place};

#[test]
fn nfr10_the_kernels_processors_are_spread_over_every_group_of_the_host() {
    // A computer of 80 processors: a full group of 64 and one of 16.
    let host = [u64::MAX, 0xffff];
    let at = |processor| place_of(&host, processor).unwrap();
    assert_eq!(
        at(0),
        Place {
            group: 0,
            number: 0,
            mask: u64::MAX
        }
    );
    assert_eq!((at(63).group, at(63).number), (0, 63));
    assert_eq!(
        at(64),
        Place {
            group: 1,
            number: 0,
            mask: 0xffff
        },
        "the processors past the first group's run in the next group"
    );
    assert_eq!((at(79).group, at(79).number), (1, 15));
    assert_eq!(
        (at(80).group, at(80).number),
        (0, 0),
        "processors past the host's wrap around"
    );
}

#[test]
fn nfr1_the_kernel_is_told_the_group_of_each_processor() {
    let host = [u64::MAX, 0xffff];
    assert_eq!(
        [0, 63, 64, 79, 80].map(|processor| group_of(&host, processor)),
        [0, 0, 1, 1, 0]
    );
    assert_eq!(group_of(&[], 5), 0, "a host with no groups is one");
}

#[test]
fn nfr10_a_groups_processors_that_run_no_threads_are_skipped() {
    let host = [0b1010, 0b1];
    let at = |processor| place_of(&host, processor).unwrap();
    assert_eq!((at(0).group, at(0).number), (0, 1));
    assert_eq!((at(1).group, at(1).number), (0, 3));
    assert_eq!((at(2).group, at(2).number), (1, 0));
}

#[test]
fn nfr10_a_host_with_no_groups_places_nothing() {
    assert_eq!(place_of(&[], 0), None);
    assert_eq!(place_of(&[0, 0], 3), None);
}

#[test]
fn nfr10_the_count_takes_every_processor_of_every_group() {
    let count = count();
    assert!(count >= 1);
    let groups = groups();
    if !groups.is_empty() {
        let in_groups: usize = groups.iter().map(|mask| mask.count_ones() as usize).sum();
        assert_eq!(count, in_groups, "every group's processors are counted");
    }
    // The standard library counts those of the calling thread's group only, on a host with
    // groups: never more than all of them.
    let one_group = std::thread::available_parallelism().map_or(1, |count| count.get());
    assert!(count >= one_group);
}

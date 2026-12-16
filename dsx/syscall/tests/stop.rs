//! The kernel's stops reach the process's side of a line, each once.
#![cfg(all(windows, target_arch = "x86_64"))]

use dsx_syscall::stop::PLACES;
use dsx_syscall::Stops;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn fr48_the_places_the_kernel_marks_reach_the_process_each_once() {
    let stops = Stops::create().unwrap();
    stops.stop(200);
    stops.stop(3);
    stops.stop(3);
    stops.stop(64);
    // A place the line has no mark for is nobody's.
    stops.stop(PLACES);
    stops.stop(usize::MAX);
    assert_eq!(stops.next().collect::<Vec<_>>(), [3, 64, 200]);

    // Asked again, a place comes again; what was taken does not.
    stops.stop(3);
    assert_eq!(stops.next().collect::<Vec<_>>(), [3]);
}

#[test]
fn fr48_a_process_that_sleeps_on_its_stops_is_woken_by_the_kernel() {
    let stops = Arc::new(Stops::create().unwrap());
    for place in [0, 239, 1, 63, 64] {
        let waits = stops.clone();
        let waiter = std::thread::spawn(move || waits.next().collect::<Vec<_>>());
        // Long enough for the other thread to be asleep; the stop is found either way.
        std::thread::sleep(Duration::from_millis(10));
        stops.stop(place);
        assert_eq!(waiter.join().unwrap(), [place]);
    }
}

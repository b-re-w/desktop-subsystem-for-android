//! The kernel's stops reach the process's side of a line, each once.
#![cfg(any(windows, target_os = "macos"))]

use dsx_syscall::stop::{Asked, PLACES};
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
    let Asked { places, apply, .. } = stops.next();
    assert_eq!(places.collect::<Vec<_>>(), [3, 64, 200]);
    assert!(!apply);

    // Asked again, a place comes again; what was taken does not.
    stops.stop(3);
    assert_eq!(stops.next().places.collect::<Vec<_>>(), [3]);
}

#[test]
fn nfr1_a_process_is_told_once_to_apply_what_is_queued_beside_its_stops() {
    let stops = Arc::new(Stops::create().unwrap());
    stops.apply();
    stops.apply();
    stops.stop(5);
    let Asked { places, apply, .. } = stops.next();
    assert_eq!(places.collect::<Vec<_>>(), [5]);
    assert!(apply);

    // It is all that a side that sleeps is woken for, and does not come again.
    let waits = stops.clone();
    let waiter = std::thread::spawn(move || waits.next());
    std::thread::sleep(Duration::from_millis(10));
    stops.apply();
    let Asked { places, apply, .. } = waiter.join().unwrap();
    assert_eq!((places.count(), apply), (0, true));
    stops.stop(1);
    assert!(!stops.next().apply);
}

#[test]
fn fr48_a_process_that_sleeps_on_its_stops_is_woken_by_the_kernel() {
    let stops = Arc::new(Stops::create().unwrap());
    for place in [0, 239, 1, 63, 64] {
        let waits = stops.clone();
        let waiter = std::thread::spawn(move || waits.next().places.collect::<Vec<_>>());
        // Long enough for the other thread to be asleep; the stop is found either way.
        std::thread::sleep(Duration::from_millis(10));
        stops.stop(place);
        assert_eq!(waiter.join().unwrap(), [place]);
    }
}

#[test]
fn x_fr35_a_process_that_sleeps_on_its_stops_is_woken_to_leave() {
    let stops = Arc::new(Stops::create().unwrap());
    let waits = stops.clone();
    let waiter = std::thread::spawn(move || waits.next());
    std::thread::sleep(Duration::from_millis(10));
    stops.leave();
    let asked = waiter.join().unwrap();
    assert_eq!(
        (asked.places.count(), asked.apply, asked.leave),
        (0, false, true)
    );
    stops.lost();
    let asked = stops.next();
    assert!(asked.lost && !asked.leave);
    stops.stop(1);
    assert!(!stops.next().lost);
}

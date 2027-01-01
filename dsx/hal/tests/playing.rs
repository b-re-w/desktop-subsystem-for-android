//! Whether the host plays any sound of the guest's. In a program of its own: every stream of a
//! process counts.

use dsx_hal::audio::{in_use, plays, JitterBuffer};

#[test]
fn nfr1_the_host_says_whether_it_plays_anything_of_the_guests() {
    assert!(!plays() && !in_use());
    let (mut one, mut other) = (JitterBuffer::default(), JitterBuffer::default());
    assert!(!plays(), "a stream that was not started plays nothing");
    one.start();
    one.start();
    other.start();
    other.pause();
    other.standby();
    assert!(plays());
    one.pause();
    assert!(!plays());
    assert!(in_use(), "a stream that is paused may go on at once");
    one.standby();
    assert!(!in_use());
    one.start();
    assert!(plays());
    // One that is closed as it plays.
    assert!(in_use());
    drop(one);
    assert!(!plays() && !in_use());
}

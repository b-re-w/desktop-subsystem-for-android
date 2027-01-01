//! The guest's side played by a connection, and the host's by a device that is played.

use std::time::Duration;

use dsx_transport::memory::connection_pair;
use dsx_transport::TransportError;

use super::played::{Played, DESCRIPTORS};
use super::*;

const SOON: Option<Duration> = Some(Duration::from_secs(20));

struct Computer {
    played: Played,
    devices: Arc<Plugged<Played>>,
    users: Arc<Users>,
}

fn computer() -> Computer {
    let played = Played::default();
    let devices = Plugged::new(played.clone());
    played.on_change(devices.teller());
    devices.changed();
    let users = Users::of(&devices);
    Computer {
        played,
        devices,
        users,
    }
}

impl Computer {
    fn connect(&self, first: &[u8]) -> Box<dyn Connection> {
        let (mut guest, host) = connection_pair();
        let (devices, users) = (Arc::clone(&self.devices), Arc::clone(&self.users));
        std::thread::spawn(move || serve(&devices, &users, Box::new(host)));
        guest.send(first).unwrap();
        Box::new(guest)
    }

    fn opens(&self, id: u8) -> Box<dyn Connection> {
        let mut guest = self.connect(&[1, id, 0, 0, 0]);
        assert_eq!(guest.recv(SOON).unwrap(), opened(0));
        guest
    }

    /// The host closes a device once its last file's end was heard of.
    fn closes(&self) {
        let until = std::time::Instant::now() + SOON.unwrap();
        while self.played.is_open().0 {
            assert!(std::time::Instant::now() < until, "it is open still");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn ask(guest: &mut dyn Connection, kind: u8, number: u32, rest: &[u8]) {
    let frame = [&[kind][..], &number.to_le_bytes(), rest].concat();
    guest.send(&frame).unwrap();
}

/// The number, the error, the count, and what came.
fn answer(guest: &mut dyn Connection) -> (u32, u32, u32, Vec<u8>) {
    let frame = guest.recv(SOON).unwrap();
    assert_eq!(frame[0], 2);
    let word = |at: usize| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
    let packets = usize::from(u16::from_le_bytes([frame[13], frame[14]]));
    (
        word(1),
        word(5),
        word(9),
        frame[15 + 8 * packets..].to_vec(),
    )
}

fn out(bytes: &[u8]) -> Vec<u8> {
    [&[0x01, 0][..], &(bytes.len() as u32).to_le_bytes(), bytes].concat()
}

fn into(endpoint: u8, flags: u8, length: u32) -> Vec<u8> {
    [&[endpoint, flags][..], &length.to_le_bytes()].concat()
}

const COUNTS: [u8; 8] = [0xc0, 1, 0, 0, 0, 0, 3, 0];

#[test]
fn fr26_usb_device_is_used_like_a_host_program_uses_it() {
    let computer = computer();
    let mut list = computer.connect(&[0]);
    let frame = list.recv(SOON).unwrap();
    assert!(frame.windows(DESCRIPTORS.len()).any(|it| it == DESCRIPTORS));

    let mut guest = computer.opens(0);
    ask(&mut *guest, 2, 1, &[0]);
    assert_eq!(answer(&mut *guest), (1, 0, 0, vec![]));
    // Two reads that wait, and then what they are to read, in the order of both.
    ask(&mut *guest, 9, 2, &into(0x81, 0, 3));
    ask(&mut *guest, 9, 3, &into(0x81, 0, 64));
    ask(&mut *guest, 9, 4, &out(b"abcdef"));
    let mut came: Vec<_> = (0..3).map(|_| answer(&mut *guest)).collect();
    came.sort();
    let all = [
        (2, 0, 3, b"abc".to_vec()),
        (3, 0, 3, b"def".to_vec()),
        (4, 0, 6, vec![]),
    ];
    assert_eq!(came, all);
    for tick in 1..=3 {
        ask(&mut *guest, 9, 5, &into(0x82, 0, 8));
        assert_eq!(answer(&mut *guest), (5, 0, 1, vec![tick]));
    }
    // Packets of several lengths, in the setting that has them.
    ask(&mut *guest, 4, 6, &[1, 1]);
    assert_eq!(answer(&mut *guest).1, 0);
    let lengths = [2u32.to_le_bytes(), 0u32.to_le_bytes(), 3u32.to_le_bytes()].concat();
    let sent = [&[0x03, 3, 0][..], &lengths, b"hello"].concat();
    ask(&mut *guest, 10, 7, &sent);
    assert_eq!(answer(&mut *guest), (7, 0, 5, vec![]));
    let room = [4u32.to_le_bytes(); 3].concat();
    ask(&mut *guest, 10, 8, &[&[0x83, 3, 0][..], &room].concat());
    assert_eq!(
        answer(&mut *guest),
        (8, 0, 5, b"he\0\0\0\0\0\0llo\0".to_vec())
    );

    // It is taken out: what is on its way ends, and so does the list's entry.
    ask(&mut *guest, 9, 9, &into(0x81, 0, 8));
    computer.played.leave();
    assert_eq!(answer(&mut *guest), (9, ESHUTDOWN, 0, vec![]));
    let left = list.recv(SOON).unwrap();
    assert!(left.len() < frame.len());
    let mut late = computer.connect(&[1, 0, 0, 0, 0]);
    assert_eq!(late.recv(SOON).unwrap(), opened(ENODEV));
}

#[test]
fn fr26_usb_device_is_held_only_while_the_app_has_it_open() {
    let computer = computer();
    let mut list = computer.connect(&[0]);
    list.recv(SOON).unwrap();
    // Its descriptors were read, and the host opened nothing for that.
    assert_eq!(computer.played.is_open(), (false, 0));

    let (mut one, mut other) = (computer.opens(0), computer.opens(0));
    assert_eq!(computer.played.is_open(), (true, 1));
    // An interface is one file's until that lets go of it, and the other file's then.
    ask(&mut *one, 2, 1, &[0]);
    assert_eq!(answer(&mut *one).1, 0);
    ask(&mut *other, 2, 1, &[0]);
    assert_eq!(answer(&mut *other).1, EBUSY);
    ask(&mut *other, 9, 2, &out(b"no"));
    assert_eq!(answer(&mut *other).1, EBUSY);
    ask(&mut *one, 3, 2, &[0]);
    assert_eq!(answer(&mut *one).1, 0);
    // The first use claims it too.
    ask(&mut *other, 9, 3, &out(b"yes"));
    assert_eq!(answer(&mut *other).1, 0);
    ask(&mut *one, 8, 4, &COUNTS);
    assert_eq!(answer(&mut *one), (4, 0, 3, vec![1, 1, 0]));

    drop(one);
    ask(&mut *other, 8, 5, &COUNTS);
    assert_eq!(answer(&mut *other), (5, 0, 3, vec![1, 1, 0]));
    // One that closes with a transfer on its way lets go of the device all the same.
    ask(&mut *other, 9, 6, &into(0x81, 0, 3));
    assert_eq!(answer(&mut *other).2, 3);
    ask(&mut *other, 9, 7, &into(0x81, 0, 3));
    drop(other);
    computer.closes();
    let mut again = computer.opens(0);
    ask(&mut *again, 8, 1, &COUNTS);
    assert_eq!(answer(&mut *again), (1, 0, 3, vec![2, 0, 0]));
}

#[test]
fn fr26_usb_device_follows_android_permission_and_host_rules() {
    let computer = computer();
    // Another program of the host has this one. Its file is there, and its interfaces are busy.
    let mut guest = computer.opens(1);
    for (kind, rest) in [(2, vec![0]), (9, out(b"x")), (9, into(0x81, 0, 1))] {
        ask(&mut *guest, kind, 1, &rest);
        assert_eq!(answer(&mut *guest), (1, EBUSY, 0, vec![]));
    }
    // One that is in no list is none of the guest's.
    for id in [2, 9, u8::MAX] {
        let mut none = computer.connect(&[1, id, 0, 0, 0]);
        assert_eq!(none.recv(SOON).unwrap(), opened(ENODEV));
    }
    // And the program serves the others as before.
    let mut other = computer.opens(0);
    ask(&mut *other, 2, 1, &[0]);
    assert_eq!(answer(&mut *other).1, 0);
}

#[test]
fn x_fr7_a_transfer_ends_as_the_guest_wants_it_to() {
    let computer = computer();
    let mut guest = computer.opens(0);
    // Taken back.
    ask(&mut *guest, 9, 1, &into(0x81, 0, 8));
    ask(&mut *guest, 11, 1, &[]);
    assert_eq!(answer(&mut *guest), (1, ENOENT, 0, vec![]));
    // Of one that is over already nothing comes again.
    ask(&mut *guest, 11, 1, &[]);
    // Less than it must have.
    ask(&mut *guest, 9, 2, &out(b"ab"));
    assert_eq!(answer(&mut *guest).0, 2);
    ask(&mut *guest, 9, 3, &into(0x81, 2, 8));
    assert_eq!(answer(&mut *guest), (3, EREMOTEIO, 2, b"ab".to_vec()));
    // An endpoint that stands still, until it is cleared.
    ask(&mut *guest, 8, 4, &[0x40, 3, 0, 0, 0, 0, 0, 0]);
    assert_eq!(answer(&mut *guest), (4, 0, 0, vec![]));
    ask(&mut *guest, 9, 5, &into(0x81, 0, 8));
    assert_eq!(answer(&mut *guest).1, EPIPE);
    ask(&mut *guest, 5, 6, &[0x81]);
    assert_eq!(answer(&mut *guest).1, 0);
    ask(&mut *guest, 9, 7, &out(b"c"));
    assert_eq!(answer(&mut *guest).0, 7);
    ask(&mut *guest, 9, 8, &into(0x81, 0, 8));
    assert_eq!(answer(&mut *guest), (8, 0, 1, b"c".to_vec()));
    // What the device has not.
    for (kind, rest) in [(2, vec![7]), (9, into(0x85, 0, 1)), (5, vec![0x85])] {
        ask(&mut *guest, kind, 9, &rest);
        assert_eq!(answer(&mut *guest).1, ENOENT);
    }
}

#[test]
fn x_nfr7_what_is_no_message_of_usbs_is_none() {
    for frame in [
        &[][..],
        &[0, 1],
        &[1, 2, 0],
        &[2, 0, 0, 0, 0],
        &[6, 0, 0, 0, 0, 1],
        &[8, 0, 0, 0, 0, 0x40, 1, 0, 0, 0, 0, 2, 0, 9],
        &[9, 0, 0, 0, 0, 0x01, 0, 2, 0, 0, 0, 9],
        &[9, 0, 0, 0, 0, 0x01, 4, 0, 0, 0, 0],
        // More than any transfer has, which no room is made for.
        &[9, 0, 0, 0, 0, 0x81, 0, 0xff, 0xff, 0xff, 0xff],
        &[10, 0, 0, 0, 0, 0x83, 1, 0, 0xff, 0xff, 0xff, 0xff],
        &[10, 0, 0, 0, 0, 0x03, 1, 0, 2, 0, 0, 0, 9],
        &[10, 0, 0, 0, 0, 0x03, 9, 0],
        &[12, 0, 0, 0, 0],
    ] {
        assert_eq!(Asked::read(frame), None, "{frame:?}");
    }
    let computer = computer();
    let mut guest = computer.opens(0);
    guest.send(&[99]).unwrap();
    assert_eq!(guest.recv(SOON), Err(TransportError::Closed));
    computer.closes();
}

#[test]
fn x_fr7_an_endpoint_is_of_the_interface_before_it() {
    let found = Interfaces::of(1, DESCRIPTORS);
    let of = [0x01, 0x81, 0x82, 0x03, 0x83, 0x04].map(|one| found.of_endpoint(one));
    assert_eq!(of, [Some(0), Some(0), Some(0), Some(1), Some(1), None]);
    assert!(found.has(0) && found.has(1) && !found.has(2));
    let all = Plugged::new(Played::default());
    all.changed();
    let one = frame(&[(7, all.of(0).unwrap())]);
    assert_eq!(Interfaces::said(&one).as_ref(), Some(&found));
    assert_eq!(Interfaces::said(&frame(&[])), None);
    assert_eq!(Interfaces::of(2, DESCRIPTORS), Interfaces::default());
    // Broken ones end the reading, and nothing else.
    for bytes in [&[0][..], &[9, 2], &[1, 1, 1], &[2, 4, 2, 5]] {
        Interfaces::of(1, bytes);
    }
}

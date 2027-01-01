//! The guest's side played by a connection, and the host's by ports that are made here.

use std::collections::VecDeque;
use std::sync::Condvar;
use std::time::Duration;

use dsx_transport::memory::connection_pair;
use dsx_transport::TransportError;

use super::*;

const SOON: Option<Duration> = Some(Duration::from_secs(20));

fn port(path: &str, modem: bool) -> Port {
    Port {
        path: path.into(),
        vendor: 0x0403,
        product: 0x6001,
        modem,
        adapter: format!("adapter of {path}"),
        interface: 0,
        name: "FT232R USB UART".into(),
        serial: "A50285BI".into(),
    }
}

#[derive(Default)]
struct State {
    came: VecDeque<io::Result<(Came, Vec<u8>)>>,
    written: Vec<u8>,
    did: Vec<String>,
    ended: bool,
}

/// A port that has what a test gives it.
#[derive(Default)]
struct Made {
    state: Mutex<State>,
    bell: Condvar,
    /// Takes bytes, and never has them.
    is_slow: bool,
}

impl Made {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn give(&self, came: io::Result<(Came, Vec<u8>)>) {
        self.lock().came.push_back(came);
        self.bell.notify_all();
    }

    fn did(&self, what: String) -> io::Result<()> {
        self.lock().did.push(what);
        Ok(())
    }
}

impl Open for Made {
    fn set(&self, line: Line) -> io::Result<()> {
        self.did(format!("{line:?}"))
    }

    fn hold(&self, holds: u8) -> io::Result<()> {
        self.did(format!("hold {holds}"))
    }

    fn hold_down(&self, down: bool) -> io::Result<()> {
        self.did(format!("down {down}"))
    }

    fn rest(&self, rests: bool) -> io::Result<()> {
        self.did(format!("rest {rests}"))
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        self.lock().written.extend(bytes);
        if !self.is_slow {
            self.give(Ok((Came::Written(bytes.len()), Vec::new())));
        }
        Ok(())
    }

    fn next(&self, into: &mut [u8]) -> io::Result<Came> {
        let mut state = self.lock();
        loop {
            if state.ended {
                return Ok(Came::End);
            }
            if let Some(came) = state.came.pop_front() {
                let (came, bytes) = came?;
                into[..bytes.len()].copy_from_slice(&bytes);
                return Ok(came);
            }
            state = self.bell.wait(state).unwrap();
        }
    }

    fn end(&self) {
        self.lock().ended = true;
        self.bell.notify_all();
    }
}

/// A port, and what it has when it is open.
type Plugged = (Port, Arc<Made>);

/// A host whose ports a test plugs in and takes out.
#[derive(Default, Clone)]
struct Fake {
    there: Arc<Mutex<Vec<Plugged>>>,
}

impl Host for Fake {
    type Given = Arc<dyn Open>;

    fn now(&self) -> io::Result<Vec<Port>> {
        let there = self.there.lock().unwrap();
        Ok(there.iter().map(|(port, _)| port.clone()).collect())
    }

    fn open(&self, port: &Port) -> io::Result<Arc<dyn Open>> {
        let there = self.there.lock().unwrap();
        let (_, made) = (there.iter().find(|(one, _)| one == port))
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        // This list has it, and whoever opened it.
        if Arc::strong_count(made) > 2 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(made.clone())
    }
}

fn plug(fake: &Fake, port: Port, made: Made) -> Arc<Made> {
    let made = Arc::new(made);
    fake.there.lock().unwrap().push((port, made.clone()));
    made
}

/// A connection of the guest's to `ports`, which began with `first`.
fn connect(ports: &Arc<Ports<Fake>>, first: &[u8]) -> impl Connection {
    let (mut guest, host) = connection_pair();
    let ports = Arc::clone(ports);
    std::thread::spawn(move || ports.serve(Box::new(host)));
    guest.send(first).unwrap();
    guest
}

#[test]
fn x_fr7_a_port_has_a_number_that_no_other_one_gets() {
    let mut list = List::default();
    let numbers = |list: &List| -> Vec<(String, u32, u32)> {
        let one = |one: &Shown| (one.port.path.clone(), one.id, one.adapter);
        list.shown.iter().map(one).collect()
    };
    let (a, mut b, c) = (port("a", false), port("b", false), port("c", true));
    // Two ports of one adapter.
    (b.adapter, b.interface) = (a.adapter.clone(), 1);
    assert!(list.take(vec![a.clone(), b.clone(), c.clone()]));
    let all = [("a".into(), 0, 0), ("b".into(), 1, 0), ("c".into(), 2, 2)];
    assert_eq!(numbers(&list), all);
    assert!(!list.take(vec![c, b.clone(), a.clone()]));
    assert!(list.take(vec![b.clone()]));
    assert_eq!(numbers(&list), [("b".into(), 1, 0)]);
    // The one that comes back is another for the guest.
    assert!(list.take(vec![b, a]));
    assert_eq!(numbers(&list), [("b".into(), 1, 0), ("a".into(), 3, 0)]);
}

#[test]
fn x_fr7_the_guest_hears_of_a_port_that_comes_and_goes() {
    let fake = Fake::default();
    let ports = Ports::new(fake.clone());
    let mut guest = connect(&ports, &[0]);
    assert_eq!(guest.recv(SOON).unwrap(), [0]);
    let made = plug(&fake, port("a", true), Made::default());
    // As the host says it: more than once for one port.
    let tell = ports.teller();
    tell();
    tell();
    let one = b"\0\0\0\0\0\0\0\0\0\x01\0\x03\x04\x01\x60\x0fFT232R USB UART\x08A50285BI";
    assert_eq!(guest.recv(SOON).unwrap(), one);
    fake.there.lock().unwrap().clear();
    tell();
    assert_eq!(guest.recv(SOON).unwrap(), [0]);
    // Nobody opened it meanwhile.
    assert_eq!(Arc::strong_count(&made), 1);
}

#[test]
fn x_fr7_a_port_is_used_as_a_program_of_the_host_uses_it() {
    let fake = Fake::default();
    let made = plug(&fake, port("a", false), Made::default());
    let ports = Ports::new(fake.clone());
    ports.changed();
    let mut guest = connect(&ports, &[1, 0, 0, 0, 0]);
    assert_eq!(guest.recv(SOON).unwrap(), [1, 0, 0, 0, 0]);

    // Another program finds it busy, and one that asks for a port that is not there, none.
    let mut other = connect(&ports, &[1, 0, 0, 0, 0]);
    assert_eq!(other.recv(SOON).unwrap(), [1, EBUSY as u8, 0, 0, 0]);
    let mut none = connect(&ports, &[1, 9, 0, 0, 0]);
    assert_eq!(none.recv(SOON).unwrap(), [1, ENODEV as u8, 0, 0, 0]);

    // 115200 bits in a second, 7 bits of data, even, two stop bits.
    guest.send(&[2, 0x00, 0xc2, 0x01, 0, 7, 1, 2, 0]).unwrap();
    guest.send(&[3, DTR]).unwrap();
    guest.send(&[4, 1]).unwrap();
    guest.send(&[6, 1]).unwrap();
    guest.send(b"\x05hello").unwrap();
    assert_eq!(guest.recv(SOON).unwrap(), [5, 5, 0, 0, 0]);
    let line = Line {
        rate: 115_200,
        bits: 7,
        two_stops: true,
        parity: Parity::Even,
        flow: false,
    };
    {
        let state = made.lock();
        assert_eq!(state.written, b"hello");
        let did = [
            format!("{line:?}"),
            "hold 1".to_owned(),
            "down true".to_owned(),
            "rest true".to_owned(),
        ];
        assert_eq!(state.did, did);
    }
    made.give(Ok((Came::Holds(CTS | CARRIER), Vec::new())));
    made.give(Ok((Came::Bytes(3), b"yes".to_vec())));
    made.give(Ok((Came::Break, Vec::new())));
    assert_eq!(guest.recv(SOON).unwrap(), [2, CTS | CARRIER]);
    assert_eq!(guest.recv(SOON).unwrap(), b"\x04yes");
    assert_eq!(guest.recv(SOON).unwrap(), [3]);
}

#[test]
fn x_fr7_a_port_is_let_go_of_when_the_guest_closes_it_though_it_takes_no_bytes() {
    let fake = Fake::default();
    let is_slow = true;
    let made = plug(
        &fake,
        port("a", false),
        Made {
            is_slow,
            ..Made::default()
        },
    );
    let ports = Ports::new(fake.clone());
    ports.changed();
    let mut guest = connect(&ports, &[1, 0, 0, 0, 0]);
    guest.recv(SOON).unwrap();
    guest.send(b"\x05never").unwrap();
    drop(guest);
    let state = made.lock();
    let (state, late) = (made.bell)
        .wait_timeout_while(state, SOON.unwrap(), |state| !state.ended)
        .unwrap();
    assert!(state.ended && !late.timed_out());
}

#[test]
fn x_fr7_the_guests_terminal_hangs_up_when_the_adapter_is_taken_out() {
    let fake = Fake::default();
    let made = plug(&fake, port("a", false), Made::default());
    let ports = Ports::new(fake.clone());
    ports.changed();
    let mut guest = connect(&ports, &[1, 0, 0, 0, 0]);
    guest.recv(SOON).unwrap();
    made.give(Err(io::Error::other("the adapter is gone")));
    assert_eq!(guest.recv(SOON), Err(TransportError::Closed));
}

#[test]
fn x_nfr7_what_is_no_message_is_none() {
    for frame in [
        &[][..],
        &[9],
        &[0, 1],
        &[1, 2, 0],
        &[6, 2],
        &[2, 0, 0, 0, 0, 9, 0, 0, 0],
        &[2, 0, 0, 0, 0, 8, 0, 5, 0],
        &[3, 4],
        &[4, 2],
        &[5],
        &[5; PIECE + 2],
    ] {
        assert_eq!(Asked::read(frame), None, "{frame:?}");
    }
    assert!(Asked::read(&[5; PIECE + 1]).is_some());
}

#[test]
fn x_fr7_an_adapter_is_known_by_its_name() {
    for (name, adapter, interface) in [
        (
            r"USB\VID_0403&PID_6001\A50285BI",
            Some((0x0403, 0x6001, "A50285BI")),
            None,
        ),
        (
            r"USB\VID_1A86&PID_7523\5&2f0a3b1c&0&2",
            Some((0x1a86, 0x7523, "")),
            None,
        ),
        // An interface, and a port on a driver's own bus: the adapter is above each.
        (r"USB\VID_0483&PID_374B&MI_02\6&1f2e&0&0002", None, Some(2)),
        (r"FTDIBUS\VID_0403+PID_6001+A50285BIA\0000", None, None),
        // A port of the computer's own, one over Bluetooth, and a hub.
        (r"ACPI\PNP0501\1", None, None),
        (r"BTHENUM\{00001101}_VID&0001004C_PID&2002\7&1", None, None),
        (r"USB\ROOT_HUB30\4&2b6a&0&0", None, None),
        ("USB", None, None),
    ] {
        assert_eq!(adapter_in(name), adapter, "{name}");
        assert_eq!(interface_in(name), interface, "{name}");
    }
}

#[test]
fn x_fr7_a_long_name_ends_with_a_whole_letter() {
    assert_eq!(named("ab"), b"\x02ab");
    let long = "\u{ac00}".repeat(NAME);
    let length = NAME / 3 * 3;
    assert_eq!(
        named(&long),
        [&[length as u8], &long.as_bytes()[..length]].concat()
    );
}

#[cfg(windows)]
#[test]
fn x_fr7_windows_says_which_ports_there_are_and_tells_of_a_change_until_it_is_dropped() {
    let ports = Ports::new(host::Computer);
    let changes = host::Changes::new(ports.teller()).unwrap();
    // Whatever this computer has: nothing of it is opened.
    host::Computer.now().unwrap();
    drop(changes);
}

/// What a kernel's process that somebody else has the better of could ask for.
#[test]
fn x_fr7_a_port_is_asked_for_by_its_number_in_the_list_alone() {
    for path in [r"\\.\COM3", r"\\?\hid#a", r"C:\a\b"] {
        assert_eq!(Asked::read(&[&[1], path.as_bytes()].concat()), None);
    }
    let fake = Fake::default();
    plug(&fake, port("a", false), Made::default());
    let ports = Ports::new(fake.clone());
    // One that is there and was never told of is none of the guest's.
    assert_eq!(ports.open(0).err(), Some(ENODEV));
    ports.changed();
    assert!(ports.open(0).is_ok());
    for id in [1, u32::MAX, u32::from_le_bytes(*b"COM3")] {
        assert_eq!(ports.open(id).err(), Some(ENODEV));
    }
    // Once it is gone its number is of no other.
    fake.there.lock().unwrap().clear();
    ports.changed();
    plug(&fake, port("b", false), Made::default());
    ports.changed();
    assert_eq!(ports.open(0).err(), Some(ENODEV));
    assert!(ports.open(1).is_ok());
}

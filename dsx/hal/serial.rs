//! The serial ports that adapters on USB give the host, which the guest has as terminals
//! (`/dev/ttyUSB0`, `/dev/ttyACM0`).
//!
//! The host's own driver has the adapter and gives programs a port. The guest's program uses that
//! port as a program of the host does: it is opened when the guest opens its terminal and let go of
//! when the guest closes it, and one that another program has is busy ([`EBUSY`]). No driver is
//! taken from the adapter, and nothing asks for the ports on a timer: the host says when one
//! comes or goes ([`Ports`]).
//!
//! The guest's kernel reaches a port over a connection to the program [`LINK`] in the kernel's
//! process. The messages are the kernel's, so each is a byte that says what it is and its fields,
//! lowest byte first ([`Asked`], [`Told`]). The first says what the connection is for:
//!
//! - [`Asked::Follow`]: every list of the ports, now and at each change ([`Told::Ports`]).
//! - [`Asked::Open`]: one port, by its number in the list. [`Told::Opened`] says how that went, and then bytes go both ways.
//!   The kernel sends at most [`WINDOW`] bytes that [`Told::Written`] did not say are with the
//!   port, so a slow port holds up nobody but its writer.
//!
//! The kernel's side is `arch/hosted/kernel/serial.c`. How the host has a port is its own
//! (`serial.mingw.rs`). A host whose own kernel is Linux has terminals of the same kind, which the guest is
//! to have as they are, so it needs no file here.

use std::io;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use dsx_transport::Connection;

#[cfg(windows)]
#[path = "serial.mingw.rs"]
pub mod host;
#[cfg(feature = "played-serial")]
#[path = "serial_played.rs"]
pub mod played;

/// What the guest's kernel calls this program.
pub const LINK: &str = "serial";

/// The most bytes on their way to a port.
pub const WINDOW: usize = 4096;

/// The most bytes in one message.
pub const PIECE: usize = 1024;

/// The most ports the guest is told of.
pub const MOST: usize = 64;

/// The most bytes of a name in the list.
pub const NAME: usize = 100;

/// The kernel's error numbers.
pub const EIO: u32 = 5;
pub const EBUSY: u32 = 16;
pub const ENODEV: u32 = 19;
pub const EINVAL: u32 = 22;

/// What this side holds at.
pub const DTR: u8 = 1;
pub const RTS: u8 = 2;

/// What the other side holds at.
pub const CTS: u8 = 1;
pub const DSR: u8 = 2;
pub const RING: u8 = 4;
pub const CARRIER: u8 = 8;

/// A port of the host's, by an adapter on USB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    /// What the host opens it by, which is no other port's while this one is there.
    pub path: String,
    pub vendor: u16,
    pub product: u16,
    /// Whether it is of the modems' class (CDC ACM), whose terminals Linux calls `ttyACM`.
    pub modem: bool,
    /// What the host calls the adapter, which may have more than one port.
    pub adapter: String,
    /// Which of the adapter's interfaces it is.
    pub interface: u8,
    /// What the adapter calls itself, or nothing where the host does not know.
    pub name: String,
    /// The adapter's serial number, or nothing for one that has none.
    pub serial: String,
}

/// A port as the guest is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Its number, which no other port has, also not once this one is gone. The guest's kernel numbers its
    /// terminals itself.
    pub id: u32,
    /// The number of the adapter, which is the first of its ports'.
    pub adapter: u32,
    pub port: Port,
}

/// How bytes go over the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    /// Bits in a second.
    pub rate: u32,
    /// Bits of data in a character, 5 to 8.
    pub bits: u8,
    pub two_stops: bool,
    pub parity: Parity,
    /// Whether the hardware holds back what the other side does not take (RTS and CTS).
    pub flow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Parity {
    None,
    Odd,
    Even,
    /// Always 1.
    Mark,
    /// Always 0.
    Space,
}

/// What comes from an open port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Came {
    /// So many bytes.
    Bytes(usize),
    /// What the other side holds at now: [`CTS`] and the others.
    Holds(u8),
    /// The other side held the line down for longer than a character (a break).
    Break,
    /// The port has so many more of the bytes it was given ([`Open::write`]).
    Written(usize),
    /// Nothing more: it was let go of ([`Open::end`]).
    End,
}

/// A port that is open.
pub trait Open: Send + Sync {
    fn set(&self, line: Line) -> io::Result<()>;
    /// Holds [`DTR`] and [`RTS`] at 1 when they are in `holds`, and else at 0.
    fn hold(&self, holds: u8) -> io::Result<()>;
    /// Holds the line down, or no more.
    fn hold_down(&self, down: bool) -> io::Result<()>;
    /// Has nothing more read, or goes on. The driver has the other side wait once its room is full,
    /// if [`Line::flow`] says so.
    fn rest(&self, rests: bool) -> io::Result<()>;
    /// Has the port take `bytes` after those before, and waits for nothing: [`Came::Written`] says
    /// once it has them.
    /// An error is an adapter that is gone, or more bytes at a time than [`WINDOW`].
    fn write(&self, bytes: &[u8]) -> io::Result<()>;
    /// Waits for what comes next. One caller at a time. The first call says what the other side
    /// holds at. An error is an adapter that is gone.
    fn next(&self, into: &mut [u8]) -> io::Result<Came>;
    /// Has whoever waits here, and whoever will, wait no more.
    fn end(&self);
}

/// A computer whose ports the guest has none of.
pub struct Without;

impl Host for Without {
    type Given = Arc<dyn Open>;

    fn now(&self) -> io::Result<Vec<Port>> {
        Ok(Vec::new())
    }

    fn open(&self, _: &Port) -> io::Result<Arc<dyn Open>> {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// The host's ports: those of the computer, or a test's.
pub trait Host: Send + Sync {
    /// What an open port is here.
    type Given;
    /// The ports there are now.
    fn now(&self) -> io::Result<Vec<Port>>;
    /// Opens one, which nobody else has then.
    fn open(&self, port: &Port) -> io::Result<Self::Given>;
}

/// What the guest's kernel asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Follow,
    Open(u32),
    Set(Line),
    Hold(u8),
    HoldDown(bool),
    Bytes(Vec<u8>),
    Rest(bool),
}

impl Asked {
    /// `None` for what is no message.
    pub fn read(frame: &[u8]) -> Option<Asked> {
        let (kind, rest) = frame.split_first()?;
        Some(match (kind, rest) {
            (0, []) => Asked::Follow,
            (1, [a, b, c, d]) => Asked::Open(u32::from_le_bytes([*a, *b, *c, *d])),
            (2, [a, b, c, d, bits @ 5..=8, stops @ 0..=1, parity, flow @ 0..=1]) => {
                Asked::Set(Line {
                    rate: u32::from_le_bytes([*a, *b, *c, *d]),
                    bits: *bits,
                    two_stops: *stops == 1,
                    parity: match parity {
                        0 => Parity::None,
                        1 => Parity::Odd,
                        2 => Parity::Even,
                        3 => Parity::Mark,
                        4 => Parity::Space,
                        _ => return None,
                    },
                    flow: *flow == 1,
                })
            }
            (3, [holds]) if holds & !(DTR | RTS) == 0 => Asked::Hold(*holds),
            (4, [down @ 0..=1]) => Asked::HoldDown(*down == 1),
            (5, bytes) if (1..=PIECE).contains(&bytes.len()) => Asked::Bytes(bytes.to_vec()),
            (6, [rests @ 0..=1]) => Asked::Rest(*rests == 1),
            _ => return None,
        })
    }
}

/// `name` as the list has it: its length, and no more of it than fits.
fn named(name: &str) -> Vec<u8> {
    let end = (0..=NAME.min(name.len())).rfind(|&at| name.is_char_boundary(at));
    let name = &name.as_bytes()[..end.unwrap_or(0)];
    [&[name.len() as u8], name].concat()
}

/// What the guest's kernel is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told<'a> {
    /// Every port there is, in place of what was told before.
    Ports(&'a [Shown]),
    /// 0, or an error number of the kernel's.
    Opened(u32),
    Holds(u8),
    Break,
    Bytes(&'a [u8]),
    /// So many bytes more are with the port.
    Written(u32),
}

impl Told<'_> {
    pub fn frame(&self) -> Vec<u8> {
        match self {
            Told::Ports(ports) => {
                let one = |one: &Shown| {
                    let port = &one.port;
                    [
                        &one.id.to_le_bytes()[..],
                        &one.adapter.to_le_bytes(),
                        &[port.modem.into(), port.interface],
                        &port.vendor.to_le_bytes(),
                        &port.product.to_le_bytes(),
                        &named(&port.name),
                        &named(&port.serial),
                    ]
                    .concat()
                };
                std::iter::once(0)
                    .chain(ports.iter().flat_map(one))
                    .collect()
            }
            Told::Opened(error) => [&[1][..], &error.to_le_bytes()].concat(),
            Told::Holds(holds) => vec![2, *holds],
            Told::Break => vec![3],
            Told::Bytes(bytes) => [&[4], *bytes].concat(),
            Told::Written(count) => [&[5][..], &count.to_le_bytes()].concat(),
        }
    }
}

/// Is told of every list. `false` once it is gone.
type Follower = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// The ports that are there.
#[derive(Default)]
struct List {
    shown: Vec<Shown>,
    /// How many there were.
    count: u32,
    followers: Vec<Follower>,
}

impl List {
    /// `now` is what there is. Whether that is another list than before.
    fn take(&mut self, now: Vec<Port>) -> bool {
        let before = (self.shown.len(), self.count);
        self.shown.retain(|one| now.contains(&one.port));
        let left = self.shown.len();
        for port in now {
            if self.shown.len() == MOST || self.shown.iter().any(|one| one.port == port) {
                continue;
            }
            let id = self.count;
            self.count += 1;
            let same = (self.shown.iter()).find(|one| one.port.adapter == port.adapter);
            let adapter = same.map_or(id, |one| one.adapter);
            self.shown.push(Shown { id, adapter, port });
        }
        (left, self.count) != before
    }
}

/// The host's ports as the guest has them.
pub struct Ports<H> {
    host: H,
    list: Mutex<List>,
}

impl<H: Host + 'static> Ports<H> {
    pub fn new(host: H) -> Arc<Ports<H>> {
        Arc::new(Ports {
            host,
            list: Mutex::default(),
        })
    }

    /// The host says that a port came or went. Tells who follows, when the list is another.
    pub fn changed(&self) {
        // The list is read with the lock held, so an older one never takes the place of a newer.
        let mut list = self.list();
        match self.host.now() {
            Ok(now) => {
                if list.take(now) {
                    let List {
                        shown, followers, ..
                    } = &mut *list;
                    let frame = Told::Ports(shown).frame();
                    followers.retain_mut(|one| one(&frame));
                }
            }
            Err(why) => eprintln!("serial: the ports cannot be read: {why}"),
        }
    }

    /// What tells of a change for as long as somebody has the ports.
    pub fn teller(self: &Arc<Self>) -> impl Fn() + Send + Sync + 'static {
        let ports: Weak<Ports<H>> = Arc::downgrade(self);
        move || {
            if let Some(ports) = ports.upgrade() {
                ports.changed();
            }
        }
    }

    fn list(&self) -> std::sync::MutexGuard<'_, List> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens the port that was told of with the number `id`, or says the kernel's error number. There is no
    /// other way to name one.
    pub fn open(&self, id: u32) -> Result<H::Given, u32> {
        let port = (self.list().shown.iter())
            .find(|one| one.id == id)
            .map(|one| one.port.clone())
            .ok_or(ENODEV)?;
        // Without the lock: a driver may take its time.
        self.host.open(&port).map_err(|why| error_number(&why))
    }

    /// Has `tell` called with the ports, now and at each change, until it says that nobody hears it.
    pub fn follow(&self, mut tell: impl FnMut(&[u8]) -> bool + Send + 'static) {
        let mut list = self.list();
        if tell(&Told::Ports(&list.shown).frame()) {
            list.followers.push(Box::new(tell));
        }
    }
}

impl<H: Host<Given = Arc<dyn Open>> + 'static> Ports<H> {
    /// Serves one connection of the guest's kernel until either side ends it.
    pub fn serve(&self, mut connection: Box<dyn Connection>) {
        let first = connection.recv(None).ok();
        match first.and_then(|frame| Asked::read(&frame)) {
            // Nothing waits for the other side: the next change finds that it is gone.
            Some(Asked::Follow) => self.follow(move |frame| connection.send(frame).is_ok()),
            Some(Asked::Open(id)) => match self.open(id) {
                Ok(port) => carry(connection, &*port),
                Err(error) => {
                    let _ = connection.send(&Told::Opened(error).frame());
                }
            },
            _ => {}
        }
    }
}

pub fn error_number(why: &io::Error) -> u32 {
    match why.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy => EBUSY,
        io::ErrorKind::NotFound => ENODEV,
        io::ErrorKind::InvalidInput => EINVAL,
        _ => EIO,
    }
}

/// Carries bytes between the guest and `port`, which the guest has open, until either is gone.
/// The guest's side is always heard: a port that takes no bytes keeps them waiting, and nobody here.
pub fn carry(mut connection: Box<dyn Connection>, port: &dyn Open) {
    let (Some(mut sender), Ok(closer)) = (connection.try_clone_sender(), connection.closer())
    else {
        return;
    };
    if sender.send(&Told::Opened(0).frame()).is_err() {
        return;
    }
    std::thread::scope(|scope| {
        let reader = std::thread::Builder::new()
            .name("serial port".into())
            .stack_size(128 << 10)
            .spawn_scoped(scope, move || {
                let mut bytes = [0; PIECE];
                loop {
                    let told = match port.next(&mut bytes) {
                        Ok(Came::Bytes(count)) => Told::Bytes(&bytes[..count]),
                        Ok(Came::Holds(holds)) => Told::Holds(holds),
                        Ok(Came::Break) => Told::Break,
                        Ok(Came::Written(count)) => Told::Written(count as u32),
                        Ok(Came::End) | Err(_) => break,
                    };
                    if sender.send(&told.frame()).is_err() {
                        break;
                    }
                }
                // The guest's terminal hangs up, also where its adapter was taken out.
                closer.close();
            });
        if reader.is_ok() {
            while let Ok(frame) = connection.recv(None) {
                if !take(port, Asked::read(&frame)) {
                    break;
                }
            }
        }
        port.end();
    });
}

/// Does what the guest asks of its port. Whether it goes on.
fn take(port: &dyn Open, asked: Option<Asked>) -> bool {
    let done = match asked {
        Some(Asked::Bytes(bytes)) => return port.write(&bytes).is_ok(),
        Some(Asked::Set(line)) => port.set(line),
        Some(Asked::Hold(holds)) => port.hold(holds),
        Some(Asked::HoldDown(down)) => port.hold_down(down),
        Some(Asked::Rest(rests)) => port.rest(rests),
        Some(Asked::Follow | Asked::Open(_)) | None => return false,
    };
    // A rate the adapter does not have leaves the port as it was.
    if let Err(why) = done {
        eprintln!("serial: a port does not do what the guest asks: {why}");
    }
    true
}

/// What Windows' name of a device says, when that is an adapter on USB:
/// `USB\VID_0403&PID_6001\A50285BI`. `None` for one of its interfaces (`&MI_00`), for a port below it on
/// a driver's own bus, and for what is not on USB.
#[cfg_attr(not(windows), allow(dead_code))]
fn adapter_in(name: &str) -> Option<(u16, u16, &str)> {
    let mut parts = name.splitn(3, '\\');
    let (bus, numbers, serial) = (parts.next()?, parts.next()?, parts.next()?);
    if !bus.eq_ignore_ascii_case("USB") || interface_in(name).is_some() {
        return None;
    }
    // Windows makes a name of its own, with this letter in it, for one that has no serial number.
    let serial = if serial.contains('&') { "" } else { serial };
    Some((
        number_in(numbers, "VID_", 4)?,
        number_in(numbers, "PID_", 4)?,
        serial,
    ))
}

/// Which interface of its adapter the device of this name is, when the adapter has several.
#[cfg_attr(not(windows), allow(dead_code))]
fn interface_in(name: &str) -> Option<u8> {
    number_in(name, "&MI_", 2)?.try_into().ok()
}

fn number_in(name: &str, word: &str, digits: usize) -> Option<u16> {
    let name = name.to_ascii_uppercase();
    let at = name.find(word)? + word.len();
    u16::from_str_radix(name.get(at..at + digits)?, 16).ok()
}

#[cfg(test)]
#[path = "serial_tests.rs"]
mod tests;

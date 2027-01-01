//! The host's devices on USB, which the guest has as the device files of Linux's own USB (`/dev/bus/usb/001/002`).
//!
//! A program of the guest uses such a device as a program of the host does. The host says which there
//! are and what their descriptors say, which it had read anyway. It opens one only once the guest's program claims an
//! interface or transfers something, and lets go of it when that one closes its file. What the host
//! refuses, since another program or a driver of its own has it, is busy for the guest ([`EBUSY`]). No driver is
//! taken from a device, nothing is installed, and there is no controller of the guest's.
//!
//! The guest's kernel reaches this over connections to the program [`LINK`] in the kernel's process. The messages
//! are the kernel's, so each is a byte that says what it is and its fields, lowest byte first
//! ([`Asked`], [`done`]). The first says what the connection is for: [`Asked::Follow`] for every list of the
//! devices, now and at each change, or [`Asked::Open`] for one of them, which one open file of the guest's is. The
//! kernel's side is `arch/hosted/kernel/usb.c`.
//!
//! What every host shares is here: the messages, who of the guest has which interface ([`Users`]), and what
//! happens when a file closes with transfers on their way. How a host does a transfer is its own ([`Open`],
//! `usb.mingw.rs`, `usb.linux.rs`).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use dsx_transport::{Connection, FrameSender};

use crate::plugged::{key, Host, Plugged};
use crate::serial::{EBUSY, EINVAL, EIO, ENODEV};

#[cfg(windows)]
#[path = "usb.mingw.rs"]
pub mod host;
#[cfg(target_os = "linux")]
#[path = "usb.linux.rs"]
pub mod host;
#[cfg(any(test, feature = "played-serial"))]
#[path = "usb_played.rs"]
pub mod played;

/// What the guest's kernel calls this program.
pub const LINK: &str = "usb";

/// The most devices the guest is told of, as many as its one bus has files for.
pub const MOST: usize = 126;

/// The kernel's error numbers.
pub const ENOENT: u32 = 2;
/// An endpoint that stands still until it is cleared.
pub const EPIPE: u32 = 32;
pub const EPROTO: u32 = 71;
pub const EOPNOTSUPP: u32 = 95;
pub const ESHUTDOWN: u32 = 108;
pub const EREMOTEIO: u32 = 121;

/// The bit of an endpoint, and of a request's kind, for what comes in.
pub const IN: u8 = 0x80;

const CONFIGURATION: u8 = 2;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;

/// A text of a device, as its descriptor is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub index: u8,
    pub language: u16,
    pub descriptor: Vec<u8>,
}

/// A device as the host says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// What the host knows it by, which is no other device's while this one is there.
    pub place: String,
    /// As the kernel numbers them (`enum usb_device_speed`).
    pub speed: u8,
    /// The configuration that it is in.
    pub configuration: u8,
    /// The device's descriptor, and each configuration's whole behind it.
    pub descriptors: Vec<u8>,
    pub texts: Vec<Text>,
}

/// The list as the guest's kernel reads it.
pub fn frame(shown: &[(u32, Device)]) -> Vec<u8> {
    let mut frame = vec![0];
    for (id, device) in shown {
        frame.extend(id.to_le_bytes());
        frame.extend(key(&device.place).to_le_bytes());
        frame.extend([device.speed, device.configuration]);
        frame.extend((device.descriptors.len() as u32).to_le_bytes());
        frame.extend(&device.descriptors);
        let length: usize = (device.texts.iter())
            .map(|text| 4 + text.descriptor.len().min(255))
            .sum();
        frame.extend((length as u32).to_le_bytes());
        for text in &device.texts {
            let bytes = &text.descriptor[..text.descriptor.len().min(255)];
            frame.push(text.index);
            frame.extend(text.language.to_le_bytes());
            frame.push(bytes.len() as u8);
            frame.extend(bytes);
        }
    }
    frame
}

/// Each descriptor in `bytes`, as its kind and its bytes.
pub fn descriptors(mut bytes: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let length = usize::from(*bytes.first()?);
        if length < 2 || length > bytes.len() {
            return None;
        }
        let (one, rest) = bytes.split_at(length);
        bytes = rest;
        Some((one[1], one))
    })
}

/// A computer whose devices the guest has none of.
pub struct Without;

impl Host for Without {
    type Item = Device;
    type Given = Arc<dyn Open>;
    const MOST: usize = 0;

    fn now(&self) -> std::io::Result<Vec<Device>> {
        Ok(Vec::new())
    }

    fn open(&self, _: &Device) -> std::io::Result<Arc<dyn Open>> {
        Err(std::io::ErrorKind::NotFound.into())
    }

    fn frame(shown: &[(u32, Device)]) -> Vec<u8> {
        frame(shown)
    }
}

/// Which interface each endpoint is of, in the configuration that a device is in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Interfaces {
    of_endpoint: HashMap<u8, u8>,
    numbers: Vec<u8>,
}

impl Interfaces {
    pub fn of(configuration: u8, bytes: &[u8]) -> Interfaces {
        let mut found = Interfaces::default();
        let (mut is_it, mut interface) = (false, None);
        for (kind, one) in descriptors(bytes) {
            match kind {
                CONFIGURATION if one.len() > 5 => is_it = one[5] == configuration,
                INTERFACE if is_it && one.len() > 2 => {
                    interface = Some(one[2]);
                    if !found.numbers.contains(&one[2]) {
                        found.numbers.push(one[2]);
                    }
                }
                ENDPOINT if is_it && one.len() > 2 => {
                    if let Some(interface) = interface {
                        found.of_endpoint.entry(one[2]).or_insert(interface);
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// Those of the one device in the list `frame` ([`frame`]), or `None` for an empty one.
    pub fn said(frame: &[u8]) -> Option<Interfaces> {
        // Its number, its key and its speed, its configuration, and then the descriptors with their length.
        let configuration = *frame.get(14)?;
        let length = u32::from_le_bytes(frame.get(15..19)?.try_into().ok()?);
        let bytes = frame.get(19..)?.get(..length as usize)?;
        Some(Interfaces::of(configuration, bytes))
    }

    pub fn has(&self, interface: u8) -> bool {
        self.numbers.contains(&interface)
    }

    pub fn of_endpoint(&self, endpoint: u8) -> Option<u8> {
        self.of_endpoint.get(&endpoint).copied()
    }
}

/// What is to be transferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Control {
        setup: [u8; 8],
    },
    /// By a bulk or an interrupt endpoint.
    Stream {
        endpoint: u8,
        /// An empty packet follows when the last one is full.
        ends_short: bool,
    },
    /// By an isochronous one, each packet with its own length.
    Packets {
        endpoint: u8,
        lengths: Vec<u32>,
    },
}

/// One transfer. What comes in goes into `bytes`, which has as many as are asked for; what goes out is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub what: What,
    pub bytes: Vec<u8>,
}

/// What became of one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// 0, or an error number of the kernel's; [`ENOENT`] for one that was taken back.
    pub error: u32,
    pub actual: u32,
    /// How many bytes of each packet, and its error number.
    pub packets: Vec<(u32, u32)>,
    /// The transfer's own bytes.
    pub bytes: Vec<u8>,
}

/// Hears of the end of a transfer, once and on any thread but the one that begins it.
pub type Done = Box<dyn FnOnce(Outcome) + Send>;

/// A transfer on its way.
pub trait Begun: Send + Sync {
    /// Takes it back. Its end comes all the same, soon.
    fn cancel(&self);
}

/// A device that is open. An error is the kernel's number.
pub trait Open: Send + Sync {
    fn claim(&self, interface: u8) -> Result<(), u32>;
    fn release(&self, interface: u8);
    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32>;
    fn clear_halt(&self, endpoint: u8) -> Result<(), u32>;
    fn reset(&self) -> Result<(), u32>;
    fn configure(&self, configuration: u8) -> Result<(), u32>;
    /// Begins a transfer on an interface that was claimed, or on none for a request to the device itself. With an
    /// error `done` is not called.
    fn begin(
        &self,
        transfer: Transfer,
        interface: Option<u8>,
        done: Done,
    ) -> Result<Arc<dyn Begun>, u32>;
}

/// An open device, and what its descriptors say of its interfaces.
pub type Given = (Arc<dyn Open>, Interfaces);

/// What the guest's kernel asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Follow,
    Open(u32),
    /// The number for the answer, and what is to be done.
    Do(u32, Do),
    Cancel(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Claim(u8),
    Release(u8),
    Alternate(u8, u8),
    ClearHalt(u8),
    Reset,
    Configure(u8),
    Transfer { transfer: Transfer, must_fill: bool },
}

const ENDS_SHORT: u8 = 1;
const MUST_FILL: u8 = 2;

/// The most bytes of one transfer, as of the kernel's side.
const LONGEST: usize = 16 << 20;

/// The bytes of a transfer: room for `length` that come in, or what there is to go out.
fn bytes_of(is_in: bool, length: usize, rest: &[u8]) -> Option<Vec<u8>> {
    match is_in {
        true if rest.is_empty() && length <= LONGEST => Some(vec![0; length]),
        false if rest.len() == length => Some(rest.to_vec()),
        _ => None,
    }
}

impl Asked {
    /// `None` for what is no message.
    pub fn read(frame: &[u8]) -> Option<Asked> {
        match frame {
            [0] => return Some(Asked::Follow),
            [1, a, b, c, d] => return Some(Asked::Open(u32::from_le_bytes([*a, *b, *c, *d]))),
            _ => {}
        }
        let (head, rest) = frame.split_at_checked(5)?;
        let number = u32::from_le_bytes(head[1..].try_into().ok()?);
        let what = match (head[0], rest) {
            (2, [interface]) => Do::Claim(*interface),
            (3, [interface]) => Do::Release(*interface),
            (4, [interface, setting]) => Do::Alternate(*interface, *setting),
            (5, [endpoint]) => Do::ClearHalt(*endpoint),
            (6, []) => Do::Reset,
            (7, [configuration]) => Do::Configure(*configuration),
            (8, rest) => {
                let (setup, rest) = rest.split_first_chunk::<8>()?;
                let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
                let bytes = bytes_of(setup[0] & IN != 0 && length != 0, length, rest)?;
                let what = What::Control { setup: *setup };
                let transfer = Transfer { what, bytes };
                Do::Transfer {
                    transfer,
                    must_fill: false,
                }
            }
            (9, [endpoint, flags, a, b, c, d, rest @ ..])
                if flags & !(ENDS_SHORT | MUST_FILL) == 0 =>
            {
                let length = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
                let bytes = bytes_of(endpoint & IN != 0, length, rest)?;
                let what = What::Stream {
                    endpoint: *endpoint,
                    ends_short: flags & ENDS_SHORT != 0,
                };
                Do::Transfer {
                    transfer: Transfer { what, bytes },
                    must_fill: flags & MUST_FILL != 0,
                }
            }
            (10, [endpoint, a, b, rest @ ..]) => {
                let count = usize::from(u16::from_le_bytes([*a, *b]));
                let (each, rest) = rest.split_at_checked(count * 4)?;
                let lengths: Vec<u32> = (each.chunks_exact(4))
                    .map(|one| u32::from_le_bytes([one[0], one[1], one[2], one[3]]))
                    .collect();
                let all: u64 = lengths.iter().map(|&length| u64::from(length)).sum();
                let is_in = endpoint & IN != 0;
                // What goes out may have room behind the last packet.
                let length = match is_in {
                    true => usize::try_from(all).ok()?,
                    false if all <= rest.len() as u64 => rest.len(),
                    false => return None,
                };
                let bytes = bytes_of(is_in, length, rest)?;
                let what = What::Packets {
                    endpoint: *endpoint,
                    lengths,
                };
                Do::Transfer {
                    transfer: Transfer { what, bytes },
                    must_fill: false,
                }
            }
            (11, []) => return Some(Asked::Cancel(number)),
            _ => return None,
        };
        Some(Asked::Do(number, what))
    }
}

/// That the device is open, or why not.
pub fn opened(error: u32) -> Vec<u8> {
    [&[1][..], &error.to_le_bytes()].concat()
}

/// What became of what was asked for with `number`, before the bytes that came in.
fn done(number: u32, outcome: &Outcome) -> Vec<u8> {
    let mut frame = vec![2];
    frame.extend(number.to_le_bytes());
    frame.extend(outcome.error.to_le_bytes());
    frame.extend(outcome.actual.to_le_bytes());
    frame.extend((outcome.packets.len() as u16).to_le_bytes());
    for (actual, error) in &outcome.packets {
        frame.extend(actual.to_le_bytes());
        frame.extend(error.to_le_bytes());
    }
    frame
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens the device of a number in the list.
pub type Opens = Box<dyn Fn(u32) -> Result<Given, u32> + Send + Sync>;

/// A device that files of the guest's have open.
struct Shared {
    device: Arc<dyn Open>,
    interfaces: Arc<Interfaces>,
    files: u32,
    /// Which file has which interface.
    claimed: HashMap<u8, u64>,
}

type Slot = Arc<Mutex<Option<Shared>>>;

/// The devices that the guest has open. The host opens each once, however many files of the guest's there
/// are of it, and who of them has an interface is known here.
pub struct Users {
    opens: Opens,
    slots: Mutex<HashMap<u32, Slot>>,
    files: std::sync::atomic::AtomicU64,
}

impl Users {
    pub fn new(opens: Opens) -> Arc<Users> {
        Arc::new(Users {
            opens,
            slots: Mutex::default(),
            files: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Those of `devices`, which this process has the list of.
    pub fn of<H>(devices: &Arc<Plugged<H>>) -> Arc<Users>
    where
        H: Host<Item = Device, Given = Arc<dyn Open>>,
    {
        let devices = Arc::clone(devices);
        Users::new(Box::new(move |id| {
            let device = devices.of(id)?;
            let interfaces = Interfaces::of(device.configuration, &device.descriptors);
            Ok((devices.open(id)?, interfaces))
        }))
    }

    fn open(self: &Arc<Self>, id: u32) -> Result<FileOf, u32> {
        let slot = Arc::clone(lock(&self.slots).entry(id).or_default());
        let mut shared = lock(&slot);
        if shared.is_none() {
            let (device, interfaces) = (self.opens)(id)?;
            *shared = Some(Shared {
                device,
                interfaces: Arc::new(interfaces),
                files: 0,
                claimed: HashMap::new(),
            });
        }
        let it = shared.as_mut().ok_or(EIO)?;
        it.files += 1;
        let number = (self.files).fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(FileOf {
            number,
            device: Some(Arc::clone(&it.device)),
            interfaces: Arc::clone(&it.interfaces),
            slot: Arc::clone(&slot),
        })
    }

    /// Serves one open file of the guest's until either side ends it.
    pub fn serve(self: &Arc<Self>, id: u32, mut connection: Box<dyn Connection>) {
        match self.open(id) {
            Ok(file) => carry(connection, &file),
            Err(error) => {
                // The guest's kernel may be gone by now.
                let _ = connection.send(&opened(error));
            }
        }
    }
}

/// Serves one connection of the guest's kernel until either side ends it.
pub fn serve<H>(devices: &Plugged<H>, users: &Arc<Users>, mut connection: Box<dyn Connection>)
where
    H: Host<Item = Device>,
{
    match connection.recv(None).ok().and_then(|it| Asked::read(&it)) {
        // Nothing waits for the other side: the next change finds that it is gone.
        Some(Asked::Follow) => devices.follow(move |frame| connection.send(frame).is_ok()),
        Some(Asked::Open(id)) => users.serve(id, connection),
        _ => {}
    }
}

/// One file of the guest's.
struct FileOf {
    number: u64,
    /// There until the file goes.
    device: Option<Arc<dyn Open>>,
    interfaces: Arc<Interfaces>,
    slot: Slot,
}

impl FileOf {
    fn device(&self) -> Result<&Arc<dyn Open>, u32> {
        self.device.as_ref().ok_or(ENODEV)
    }

    fn claim(&self, interface: u8) -> Result<(), u32> {
        if !self.interfaces.has(interface) {
            return Err(ENOENT);
        }
        let mut shared = lock(&self.slot);
        let shared = shared.as_mut().ok_or(ENODEV)?;
        match shared.claimed.get(&interface) {
            Some(file) if *file == self.number => return Ok(()),
            Some(_) => return Err(EBUSY),
            None => {}
        }
        shared.device.claim(interface)?;
        shared.claimed.insert(interface, self.number);
        Ok(())
    }

    fn release(&self, interface: u8) -> Result<(), u32> {
        let mut shared = lock(&self.slot);
        let shared = shared.as_mut().ok_or(ENODEV)?;
        if shared.claimed.get(&interface) != Some(&self.number) {
            return Err(EINVAL);
        }
        shared.claimed.remove(&interface);
        shared.device.release(interface);
        Ok(())
    }

    /// The interface that a transfer is of. A program need not have claimed it: the first use does, as in Linux.
    fn interface_for(&self, what: &What) -> Result<Option<u8>, u32> {
        let interface = match what {
            What::Control { setup } => {
                let (vendors, to) = (setup[0] & 0x60 == 0x40, setup[0] & 0x1f);
                match to {
                    1 if !vendors && self.interfaces.has(setup[4]) => setup[4],
                    2 if !vendors && setup[4] & !IN != 0 => {
                        self.interfaces.of_endpoint(setup[4]).ok_or(ENOENT)?
                    }
                    _ => return Ok(None),
                }
            }
            What::Stream { endpoint, .. } | What::Packets { endpoint, .. } => {
                self.interfaces.of_endpoint(*endpoint).ok_or(ENOENT)?
            }
        };
        self.claim(interface)?;
        Ok(Some(interface))
    }

    fn does(&self, what: &Do) -> Result<(), u32> {
        let device = self.device()?;
        match *what {
            Do::Claim(interface) => self.claim(interface),
            Do::Release(interface) => self.release(interface),
            Do::Alternate(interface, setting) => {
                self.claim(interface)?;
                device.alternate(interface, setting)
            }
            Do::ClearHalt(endpoint) => {
                let interface = self.interfaces.of_endpoint(endpoint).ok_or(ENOENT)?;
                self.claim(interface)?;
                device.clear_halt(endpoint)
            }
            Do::Reset => device.reset(),
            Do::Configure(configuration) => {
                // Not under another file's hands.
                match lock(&self.slot)
                    .as_ref()
                    .is_some_and(|it| !it.claimed.is_empty())
                {
                    true => Err(EBUSY),
                    false => device.configure(configuration),
                }
            }
            Do::Transfer { .. } => Err(EINVAL),
        }
    }
}

impl Drop for FileOf {
    fn drop(&mut self) {
        let mut slot = lock(&self.slot);
        self.device = None;
        let Some(shared) = slot.as_mut() else { return };
        let own: Vec<u8> = (shared.claimed.iter())
            .filter(|(_, file)| **file == self.number)
            .map(|(interface, _)| *interface)
            .collect();
        for interface in own {
            shared.claimed.remove(&interface);
            shared.device.release(interface);
        }
        shared.files -= 1;
        if shared.files == 0 {
            // With the lock held, so that whoever opens it next finds it let go of.
            *slot = None;
        }
    }
}

/// The transfers of one file that are on their way, by the kernel's numbers.
#[derive(Default)]
struct Going {
    begun: Mutex<HashMap<u32, Option<Arc<dyn Begun>>>>,
    less: Condvar,
}

/// Does what the guest asks of `file` until either side is gone.
fn carry(mut connection: Box<dyn Connection>, file: &FileOf) {
    let Some(mut sender) = connection.try_clone_sender() else {
        return;
    };
    if sender.send(&opened(0)).is_err() {
        return;
    }
    let sender: Arc<Mutex<Box<dyn FrameSender>>> = Arc::new(Mutex::new(sender));
    let going = Arc::new(Going::default());
    let answer = |number, error| {
        let outcome = Outcome {
            error,
            ..Outcome::default()
        };
        lock(&sender).send(&done(number, &outcome)).is_ok()
    };
    while let Ok(frame) = connection.recv(None) {
        let goes_on = match Asked::read(&frame) {
            Some(Asked::Do(
                number,
                Do::Transfer {
                    transfer,
                    must_fill,
                },
            )) => match begin(file, number, transfer, must_fill, &going, &sender) {
                Ok(()) => true,
                Err(error) => answer(number, error),
            },
            Some(Asked::Do(number, what)) => {
                answer(number, file.does(&what).err().unwrap_or_default())
            }
            Some(Asked::Cancel(number)) => {
                let begun = lock(&going.begun).get(&number).cloned().flatten();
                if let Some(begun) = begun {
                    begun.cancel();
                }
                true
            }
            Some(Asked::Follow | Asked::Open(_)) | None => false,
        };
        if !goes_on {
            break;
        }
    }
    // The device is let go of once nothing of this file's is on its way any more.
    let mut begun = lock(&going.begun);
    let all: Vec<_> = begun.values().flatten().cloned().collect();
    drop(begun);
    for one in all {
        one.cancel();
    }
    begun = lock(&going.begun);
    while !begun.is_empty() {
        begun = (going.less.wait(begun)).unwrap_or_else(PoisonError::into_inner);
    }
}

fn begin(
    file: &FileOf,
    number: u32,
    transfer: Transfer,
    must_fill: bool,
    going: &Arc<Going>,
    sender: &Arc<Mutex<Box<dyn FrameSender>>>,
) -> Result<(), u32> {
    let interface = file.interface_for(&transfer.what)?;
    let wanted = transfer.bytes.len() as u32;
    let is_in = match &transfer.what {
        What::Control { setup } => setup[0] & IN != 0,
        What::Stream { endpoint, .. } | What::Packets { endpoint, .. } => endpoint & IN != 0,
    };
    let has_packets = matches!(transfer.what, What::Packets { .. });
    // Before it begins, since its end may come before the call is back.
    lock(&going.begun).insert(number, None);
    let (ends, sends) = (Arc::clone(going), Arc::clone(sender));
    let at_end = move |mut outcome: Outcome| {
        if must_fill && outcome.error == 0 && outcome.actual < wanted {
            outcome.error = EREMOTEIO;
        }
        let came = match (is_in, has_packets) {
            (false, _) => &[][..],
            (true, true) => &outcome.bytes[..],
            (true, false) => &outcome.bytes[..outcome.bytes.len().min(outcome.actual as usize)],
        };
        let _ = lock(&sends).send_parts(&[&done(number, &outcome), came]);
        // The other side of the connection closes once the file has nothing on its way.
        lock(&ends.begun).remove(&number);
        ends.less.notify_all();
    };
    match (file.device()?).begin(transfer, interface, Box::new(at_end)) {
        Ok(begun) => {
            if let Some(one) = lock(&going.begun).get_mut(&number) {
                *one = Some(begun);
            }
            Ok(())
        }
        Err(error) => {
            lock(&going.begun).remove(&number);
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "usb_tests.rs"]
mod tests;

//! Linux's devices on USB: which there are and what their descriptors say, as sysfs has it, and one that is open
//! through the kernel's own device files (usbfs).
//!
//! Linux lets a program use an interface that no driver has. Of one that a driver has it says that it is busy, which
//! is what the guest hears. The device is opened by whom this process has for it, and comes here without the
//! right to take a driver from it.

use std::collections::HashSet;
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use dsx_kernel::links::{hear, Hearing};

use super::{Begun, Device, Done, Open, Outcome, Text, Transfer, What, EINVAL, EIO, MOST};
use crate::gamepads::host::uevents;
use crate::plugged::Host;

/// Where the host's kernel describes its devices.
const DEVICES: &str = "/sys/bus/usb/devices";
/// The class of a hub, which is none of the guest's devices.
const HUB: u8 = 9;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/* What there is. */

fn text_of(folder: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(folder.join(name)).ok()?;
    Some(text.trim_end_matches('\n').to_owned())
}

/// A device's bus and its number there, by which its file is called.
fn place_of(bus: u8, number: u8) -> String {
    format!("{bus}-{number}")
}

fn numbers_in(place: &str) -> Option<(u8, u8)> {
    let (bus, number) = place.split_once('-')?;
    Some((bus.parse().ok()?, number.parse().ok()?))
}

fn speed_of(text: &str) -> u8 {
    match text {
        "1.5" => 1,
        "12" => 2,
        "480" => 3,
        "5000" => 5,
        "10000" | "20000" => 6,
        _ => 0,
    }
}

/// The device that `folder` describes, or `None` for a hub and for what is no device.
fn described(folder: &Path) -> Option<Device> {
    let descriptors = std::fs::read(folder.join("descriptors")).ok()?;
    if descriptors.len() < 18 || descriptors[4] == HUB {
        return None;
    }
    let number = |name| text_of(folder, name)?.trim().parse::<u8>().ok();
    let mut texts = vec![Text {
        index: 0,
        language: 0,
        descriptor: vec![4, 3, 9, 4],
    }];
    for (at, name) in [(14, "manufacturer"), (15, "product"), (16, "serial")] {
        let index = descriptors[at];
        let Some(says) = text_of(folder, name).filter(|_| index != 0) else {
            continue;
        };
        let units: Vec<u8> = says
            .encode_utf16()
            .take(126)
            .flat_map(u16::to_le_bytes)
            .collect();
        texts.push(Text {
            index,
            language: 0x409,
            descriptor: [&[units.len() as u8 + 2, 3][..], &units].concat(),
        });
    }
    Some(Device {
        place: place_of(number("busnum")?, number("devnum")?),
        speed: speed_of(&text_of(folder, "speed").unwrap_or_default()),
        // A device that is in none has none to say.
        configuration: number("bConfigurationValue").unwrap_or_default(),
        descriptors,
        texts,
    })
}

fn devices_in(folder: &Path) -> io::Result<Vec<Device>> {
    let entries = match std::fs::read_dir(folder) {
        // A computer without USB.
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found: Vec<Device> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            // An interface's has its device's in front of a colon.
            let is_device = !entry.file_name().to_string_lossy().contains(':');
            is_device.then(|| described(&entry.path()))?
        })
        .collect();
    found.sort_by(|one, other| one.place.cmp(&other.place));
    Ok(found)
}

/// Whether the host's kernel says that a device on USB came or went.
fn is_of_a_device(message: &[u8]) -> bool {
    let has = |line: &[u8]| message.split(|&byte| byte == 0).any(|one| one == line);
    has(b"SUBSYSTEM=usb")
        && has(b"DEVTYPE=usb_device")
        && [&b"ACTION=add"[..], b"ACTION=remove", b"ACTION=bind"]
            .iter()
            .any(|one| has(one))
}

/// Calls `tell` when a device comes or goes, with no thread that waits for that alone.
pub fn follow(tell: impl Fn() + Send + Sync + 'static) -> io::Result<Hearing> {
    let socket = uevents().ok_or_else(io::Error::last_os_error)?;
    hear(socket, move |fd| {
        let (mut came, mut buffer) = (false, [0u8; 8 << 10]);
        loop {
            // SAFETY: room of the length that is said, of this frame's own.
            let got = unsafe { libc::recv(fd, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
            let Ok(got) = usize::try_from(got) else {
                // Some were lost: what there is now says what they said.
                let why = io::Error::last_os_error().raw_os_error();
                came |= why == Some(libc::ENOBUFS);
                if why == Some(libc::ENOBUFS) || why == Some(libc::EINTR) {
                    continue;
                }
                break;
            };
            came |= is_of_a_device(&buffer[..got]);
        }
        if came {
            tell();
        }
        true
    })
}

/// Opens the device of a bus and a number there.
type Opens = Box<dyn Fn(u8, u8) -> io::Result<File> + Send + Sync>;

/// This computer's devices, each opened by who is asked for it.
pub struct Computer(Opens);

impl Computer {
    pub fn new(opens: impl Fn(u8, u8) -> io::Result<File> + Send + Sync + 'static) -> Computer {
        Computer(Box::new(opens))
    }
}

impl Host for Computer {
    type Item = Device;
    type Given = Arc<dyn Open>;
    const MOST: usize = MOST;

    fn now(&self) -> io::Result<Vec<Device>> {
        devices_in(Path::new(DEVICES))
    }

    fn open(&self, device: &Device) -> io::Result<Arc<dyn Open>> {
        let (bus, number) = numbers_in(&device.place).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Arc::new(Opened::new((self.0)(bus, number)?)?))
    }

    fn frame(shown: &[(u32, Device)]) -> Vec<u8> {
        super::frame(shown)
    }
}

/* One that is open. */

/// A command of usbfs': which way its argument goes, its number, and the argument's length.
const fn command(way: u32, number: u32, length: usize) -> libc::c_ulong {
    (way << 30 | (length as u32) << 16 | (b'U' as u32) << 8 | number) as libc::c_ulong
}

const SET_INTERFACE: libc::c_ulong = command(2, 4, 8);
const SET_CONFIGURATION: libc::c_ulong = command(2, 5, 4);
const SUBMIT: libc::c_ulong = command(2, 10, size_of::<Urb>());
const DISCARD: libc::c_ulong = command(0, 11, 0);
const REAP_NOW: libc::c_ulong = command(1, 13, size_of::<*mut c_void>());
const CLAIM: libc::c_ulong = command(2, 15, 4);
const RELEASE: libc::c_ulong = command(2, 16, 4);
const RESET: libc::c_ulong = command(0, 20, 0);
const CLEAR_HALT: libc::c_ulong = command(2, 21, 4);
const DROP_PRIVILEGES: libc::c_ulong = command(1, 30, 4);

const KIND_PACKETS: u8 = 0;
const KIND_CONTROL: u8 = 2;
/// Of an interrupt endpoint too, which the kernel tells apart by itself.
const KIND_BULK: u8 = 3;
const AS_SOON_AS_CAN_BE: u32 = 2;
const ZERO_PACKET: u32 = 0x40;

/// `struct usbdevfs_urb`, before its packets.
#[repr(C)]
struct Urb {
    kind: u8,
    endpoint: u8,
    status: i32,
    flags: u32,
    buffer: *mut u8,
    length: i32,
    actual: i32,
    start: i32,
    packets: i32,
    errors: i32,
    signal: u32,
    context: *mut c_void,
}

/// `struct usbdevfs_iso_packet_desc`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Packet {
    length: u32,
    actual: u32,
    status: u32,
}

/// The most packets that one transfer has here, as on the kernel's side.
const PACKETS: usize = 128;

/// A transfer that the host's kernel has, until it is reaped.
#[repr(C)]
struct Operation {
    urb: Urb,
    /// Right behind it, where the kernel looks for them.
    packets: [Packet; PACKETS],
    /// What goes and comes, with the setup packet in front of a control transfer's.
    bytes: Vec<u8>,
    skipped: usize,
    done: Option<Done>,
}

/// What the file and the thread that reaps share.
struct Shared {
    file: File,
    /// Where each transfer is that is not over.
    going: Mutex<HashSet<usize>>,
}

struct Going {
    shared: Arc<Shared>,
    at: usize,
}

impl Begun for Going {
    fn cancel(&self) {
        let going = lock(&self.shared.going);
        if going.contains(&self.at) {
            // SAFETY: it is not over while the lock is held, so what the kernel was given is there. One that is
            // over and not reaped yet is refused.
            unsafe { libc::ioctl(self.shared.file.as_raw_fd(), DISCARD as _, self.at) };
        }
    }
}

fn last() -> u32 {
    let error = io::Error::last_os_error().raw_os_error();
    error.map_or(EIO, |error| error as u32)
}

impl Shared {
    /// Takes back every transfer that is over. `false` once the device is gone and nothing is left.
    fn reap(&self) -> bool {
        loop {
            let mut urb: *mut Urb = std::ptr::null_mut();
            // SAFETY: an open device file, and a pointer for the call to fill.
            if unsafe { libc::ioctl(self.file.as_raw_fd(), REAP_NOW as _, &mut urb) } != 0 {
                let why = io::Error::last_os_error().raw_os_error();
                return matches!(why, Some(libc::EAGAIN | libc::EINTR));
            }
            lock(&self.going).remove(&(urb as usize));
            // SAFETY: what `begin` gave the kernel, which is done with it and gives it back once.
            let mut operation = unsafe { Box::from_raw(urb.cast::<Operation>()) };
            let count = operation.urb.packets.max(0) as usize;
            let error = |status: i32| status.unsigned_abs();
            let is_packets = operation.urb.kind == KIND_PACKETS;
            let packets: Vec<(u32, u32)> = match is_packets {
                true => (operation.packets[..count].iter())
                    .map(|one| (one.actual, error(one.status as i32)))
                    .collect(),
                false => Vec::new(),
            };
            let mut bytes = std::mem::take(&mut operation.bytes);
            bytes.drain(..operation.skipped);
            let actual = match is_packets {
                true => packets.iter().map(|(actual, _)| actual).sum(),
                false => operation.urb.actual.max(0) as u32,
            };
            let outcome = Outcome {
                error: error(operation.urb.status),
                actual,
                packets,
                bytes,
            };
            if let Some(done) = operation.done.take() {
                done(outcome);
            }
        }
    }
}

/// A device file, and the thread that hears of the ends of its transfers, for as long as it is open.
pub struct Opened {
    shared: Arc<Shared>,
    stop: OwnedFd,
    reaper: Option<JoinHandle<()>>,
}

/// Opens a device with this process's own rights, as a file that takes no driver of the host's away. Interfaces
/// that no driver has are claimed as by any.
pub fn open_here(bus: u8, number: u8) -> io::Result<File> {
    let file = (File::options().read(true).write(true))
        .open(format!("/dev/bus/usb/{bus:03}/{number:03}"))?;
    let all = u32::MAX;
    // SAFETY: an open device file, and a number that the call reads.
    match unsafe { libc::ioctl(file.as_raw_fd(), DROP_PRIVILEGES as _, &all) } {
        0 => Ok(file),
        _ => Err(io::Error::last_os_error()),
    }
}

impl Opened {
    pub fn new(file: File) -> io::Result<Opened> {
        // SAFETY: plain flags; the result is checked and owned at once.
        let stop = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if stop < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: made just now.
        let stop = unsafe { OwnedFd::from_raw_fd(stop) };
        let shared = Arc::new(Shared {
            file,
            going: Mutex::default(),
        });
        let (reaps, stops) = (Arc::clone(&shared), stop.try_clone()?);
        let reaper = std::thread::Builder::new()
            .name("usb device".into())
            .stack_size(128 << 10)
            .spawn(move || loop {
                let wait = |fd, events| libc::pollfd {
                    fd,
                    events,
                    revents: 0,
                };
                let mut waits = [
                    wait(stops.as_raw_fd(), libc::POLLIN),
                    // usbfs says by this that a transfer is over.
                    wait(reaps.file.as_raw_fd(), libc::POLLOUT),
                ];
                // SAFETY: two entries of this frame's own; it sleeps until one is ready.
                let ready = unsafe { libc::poll(waits.as_mut_ptr(), 2, -1) };
                if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if ready < 0 || waits[0].revents != 0 || !reaps.reap() {
                    return;
                }
            })?;
        Ok(Opened {
            shared,
            stop,
            reaper: Some(reaper),
        })
    }

    fn asks<T>(&self, what: libc::c_ulong, with: &T) -> Result<(), u32> {
        // SAFETY: an open device file, and an argument of the command's kind that outlives the call.
        match unsafe { libc::ioctl(self.shared.file.as_raw_fd(), what as _, with) } {
            0 => Ok(()),
            _ => Err(last()),
        }
    }
}

impl Open for Opened {
    fn claim(&self, interface: u8) -> Result<(), u32> {
        self.asks(CLAIM, &u32::from(interface))
    }

    fn release(&self, interface: u8) {
        let _ = self.asks(RELEASE, &u32::from(interface));
    }

    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32> {
        self.asks(SET_INTERFACE, &[u32::from(interface), u32::from(setting)])
    }

    fn clear_halt(&self, endpoint: u8) -> Result<(), u32> {
        self.asks(CLEAR_HALT, &u32::from(endpoint))
    }

    fn reset(&self) -> Result<(), u32> {
        self.asks(RESET, &0u32)
    }

    fn configure(&self, configuration: u8) -> Result<(), u32> {
        self.asks(SET_CONFIGURATION, &u32::from(configuration))
    }

    fn begin(&self, transfer: Transfer, _: Option<u8>, done: Done) -> Result<Arc<dyn Begun>, u32> {
        let (mut kind, mut endpoint, mut flags) = (KIND_BULK, 0, 0);
        let mut packets = [Packet::default(); PACKETS];
        let (mut count, mut skipped, mut bytes) = (0, 0, transfer.bytes);
        match &transfer.what {
            What::Control { setup } => {
                kind = KIND_CONTROL;
                skipped = setup.len();
                bytes.splice(..0, *setup);
            }
            What::Stream {
                endpoint: of,
                ends_short,
            } => {
                endpoint = *of;
                flags = if *ends_short { ZERO_PACKET } else { 0 };
            }
            What::Packets {
                endpoint: of,
                lengths,
            } => {
                (kind, endpoint, flags) = (KIND_PACKETS, *of, AS_SOON_AS_CAN_BE);
                count = lengths.len();
                let places = packets.get_mut(..count).ok_or(EINVAL)?;
                for (place, &length) in places.iter_mut().zip(lengths) {
                    place.length = length;
                }
            }
        }
        let mut operation = Box::new(Operation {
            urb: Urb {
                kind,
                endpoint,
                status: 0,
                flags,
                buffer: bytes.as_mut_ptr(),
                length: i32::try_from(bytes.len()).map_err(|_| EINVAL)?,
                actual: 0,
                start: 0,
                packets: count as i32,
                errors: 0,
                signal: 0,
                context: std::ptr::null_mut(),
            },
            packets,
            bytes,
            skipped,
            done: Some(done),
        });
        if operation.bytes.is_empty() {
            operation.urb.buffer = std::ptr::null_mut();
        }
        let at = Box::into_raw(operation);
        let mut going = lock(&self.shared.going);
        // SAFETY: made above, and the kernel's from the call on, until it is reaped.
        let error = unsafe { libc::ioctl(self.shared.file.as_raw_fd(), SUBMIT as _, at) };
        if error != 0 {
            let why = last();
            // SAFETY: as above, and given up once.
            drop(unsafe { Box::from_raw(at) });
            return Err(why);
        }
        // Its end is not told before this: the reaper waits for the lock.
        going.insert(at as usize);
        drop(going);
        Ok(Arc::new(Going {
            shared: Arc::clone(&self.shared),
            at: at as usize,
        }))
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let one = 1u64;
        // SAFETY: an eventfd of this value's, and eight bytes.
        unsafe { libc::write(self.stop.as_raw_fd(), (&raw const one).cast(), 8) };
        if let Some(reaper) = self.reaper.take() {
            let _ = reaper.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::played::DESCRIPTORS;

    #[test]
    fn x_fr7_linux_says_which_devices_there_are_without_one_being_opened() {
        let root = std::env::temp_dir().join(format!("dsx-usb-{}", std::process::id()));
        let of = |name: &str, files: &[(&str, &[u8])]| {
            let folder = root.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            for (file, bytes) in files {
                std::fs::write(folder.join(file), bytes).unwrap();
            }
        };
        let mut hub = DESCRIPTORS.to_vec();
        hub[4] = HUB;
        of(
            "usb1",
            &[
                ("descriptors", &hub),
                ("busnum", b"1\n"),
                ("devnum", b"1\n"),
            ],
        );
        of("1-4:1.0", &[("bInterfaceNumber", b"00\n")]);
        of(
            "1-4",
            &[
                ("descriptors", DESCRIPTORS),
                ("busnum", b"1\n"),
                ("devnum", b"12\n"),
                ("speed", b"480\n"),
                ("bConfigurationValue", b"1\n"),
                ("product", "\u{ac00} scope\n".as_bytes()),
            ],
        );
        let found = devices_in(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let [device] = &found.unwrap()[..] else {
            panic!("the hub or an interface is a device too");
        };
        assert_eq!((&*device.place, device.speed), ("1-12", 3));
        assert_eq!(numbers_in(&device.place), Some((1, 12)));
        assert_eq!(device.descriptors, DESCRIPTORS);
        assert_eq!(device.texts.len(), 2);
        assert_eq!(device.texts[1].index, 2);
        assert_eq!(device.texts[1].descriptor[..4], [16, 3, 0, 0xac]);
        assert!(devices_in(&root).unwrap().is_empty());
    }

    #[test]
    fn x_fr7_only_a_device_that_comes_or_goes_is_news() {
        let says = |lines: &[&str]| is_of_a_device(lines.join("\0").as_bytes());
        assert!(says(&[
            "add@/a",
            "ACTION=add",
            "SUBSYSTEM=usb",
            "DEVTYPE=usb_device"
        ]));
        assert!(says(&[
            "ACTION=remove",
            "SUBSYSTEM=usb",
            "DEVTYPE=usb_device"
        ]));
        assert!(!says(&[
            "ACTION=add",
            "SUBSYSTEM=usb",
            "DEVTYPE=usb_interface"
        ]));
        assert!(!says(&["ACTION=add", "SUBSYSTEM=block", "DEVTYPE=disk"]));
    }

    #[test]
    fn x_fr7_the_kernel_is_asked_by_its_own_numbers() {
        // As include/uapi/linux/usbdevice_fs.h has them on a processor of 64 bits.
        assert_eq!(SUBMIT, 0x8038_550a);
        assert_eq!(REAP_NOW, 0x4008_550d);
        assert_eq!(CLAIM, 0x8004_550f);
        assert_eq!(DROP_PRIVILEGES, 0x4004_551e);
        assert_eq!(std::mem::offset_of!(Operation, packets), 56);
    }
}

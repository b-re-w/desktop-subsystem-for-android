//! Devices on USB that are played, for the tests and for a kernel made to be tested. Never in a build that ships.
//!
//! The first has every kind of endpoint, and a program sees in it what reached the host:
//!
//! - What goes out by the bulk endpoint 0x01 comes back by 0x81, in order, and waits there until somebody reads.
//! - The interrupt endpoint 0x82 gives a byte more each time: 1, 2, 3.
//! - What goes out by the isochronous 0x03 comes back by 0x83, packet by packet; where there is none a
//!   packet is empty. They are of interface 1, in its setting 1.
//! - The request 1 of a vendor's kind gives how often the host opened the device, and whether interfaces 0 and 1 are
//!   claimed. 2 takes the device out. 3 has 0x81 stand still until it is cleared.
//!
//! Another program of the host has the second one.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{
    Begun, Device, Done, Open, Outcome, Text, Transfer, What, EBUSY, EINVAL, ENODEV, ENOENT, EPIPE,
    ESHUTDOWN, IN, MOST,
};
use crate::plugged::Host;

type Tell = Box<dyn Fn() + Send + Sync>;

struct Waits {
    number: u64,
    transfer: Transfer,
    done: Done,
}

#[derive(Default)]
struct State {
    left: bool,
    opens: u8,
    is_open: bool,
    claimed: [bool; 2],
    stands_still: bool,
    echo: VecDeque<u8>,
    packets: VecDeque<Vec<u8>>,
    ticks: u8,
    number: u64,
    waits: VecDeque<Waits>,
    tell: Option<Tell>,
}

/// The computer whose devices these are.
#[derive(Clone, Default)]
pub struct Played(Arc<Mutex<State>>);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text(index: u8, says: &str) -> Text {
    let units = says.encode_utf16().flat_map(u16::to_le_bytes);
    let mut descriptor = vec![0, 3];
    descriptor.extend(units);
    descriptor[0] = descriptor.len() as u8;
    Text {
        index,
        language: 0x409,
        descriptor,
    }
}

/// The descriptors of both.
pub const DESCRIPTORS: &[u8] = &[
    // The device: USB 2.0, a kind of its own for each interface, 1209:0001, two texts and a serial number.
    18, 1, 0, 2, 0, 0, 0, 64, 0x09, 0x12, 1, 0, 0, 1, 1, 2, 3, 1,
    // The one configuration, 71 bytes with its two interfaces.
    9, 2, 71, 0, 2, 1, 0, 0x80, 50,
    // Interface 0, a vendor's own: bulk out and in, and interrupt in.
    9, 4, 0, 0, 3, 0xff, 0, 0, 0, 7, 5, 0x01, 2, 0, 2, 0, 7, 5, 0x81, 2, 0, 2, 0, 7, 5, 0x82, 3, 8,
    0, 4, // Interface 1 with nothing, and with the isochronous two.
    9, 4, 1, 0, 0, 0xff, 0, 0, 0, 9, 4, 1, 1, 2, 0xff, 0, 0, 0, 7, 5, 0x03, 1, 64, 0, 1, 7, 5,
    0x83, 1, 64, 0, 1,
];

fn device(place: &str, serial: &str) -> Device {
    let mut languages = text(0, "");
    languages.language = 0;
    languages.descriptor = vec![4, 3, 9, 4];
    Device {
        place: place.into(),
        speed: 3,
        configuration: 1,
        descriptors: DESCRIPTORS.to_vec(),
        texts: vec![
            languages,
            text(1, "DSX"),
            text(2, "Played device"),
            text(3, serial),
        ],
    }
}

impl Played {
    /// Has `tell` called when the device is taken out.
    pub fn on_change(&self, tell: impl Fn() + Send + Sync + 'static) {
        lock(&self.0).tell = Some(Box::new(tell));
    }

    /// Whether the host has it open now, and how often it had.
    pub fn is_open(&self) -> (bool, u8) {
        let state = lock(&self.0);
        (state.is_open, state.opens)
    }

    /// Takes it out.
    pub fn leave(&self) {
        let (waits, tell) = {
            let mut state = lock(&self.0);
            state.left = true;
            (std::mem::take(&mut state.waits), state.tell.take())
        };
        for one in waits {
            end(one, ESHUTDOWN, 0);
        }
        // The list asks for what there is, which takes the lock above.
        if let Some(tell) = tell {
            tell();
        }
    }
}

impl Host for Played {
    type Item = Device;
    type Given = Arc<dyn Open>;
    const MOST: usize = MOST;

    fn now(&self) -> io::Result<Vec<Device>> {
        let first = (!lock(&self.0).left).then(|| device("played", "FIRST"));
        Ok(first
            .into_iter()
            .chain([device("taken", "SECOND")])
            .collect())
    }

    fn open(&self, device: &Device) -> io::Result<Arc<dyn Open>> {
        if device.place != "played" {
            return Ok(Arc::new(Taken));
        }
        let mut state = lock(&self.0);
        if state.is_open {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        state.is_open = true;
        state.opens += 1;
        Ok(Arc::new(Opened(self.clone())))
    }

    fn frame(shown: &[(u32, Device)]) -> Vec<u8> {
        super::frame(shown)
    }
}

/// One whose interfaces the host gives nobody.
struct Taken;

impl Open for Taken {
    fn claim(&self, _: u8) -> Result<(), u32> {
        Err(EBUSY)
    }

    fn release(&self, _: u8) {}

    fn alternate(&self, _: u8, _: u8) -> Result<(), u32> {
        Err(EBUSY)
    }

    fn clear_halt(&self, _: u8) -> Result<(), u32> {
        Err(EBUSY)
    }

    fn reset(&self) -> Result<(), u32> {
        Err(EBUSY)
    }

    fn configure(&self, _: u8) -> Result<(), u32> {
        Err(EBUSY)
    }

    fn begin(&self, _: Transfer, _: Option<u8>, _: Done) -> Result<Arc<dyn Begun>, u32> {
        Err(EBUSY)
    }
}

/// Ends one as a host does, on a thread that is not the caller's.
fn end(one: Waits, error: u32, actual: usize) {
    end_with(one, error, actual, Vec::new());
}

fn end_with(one: Waits, error: u32, actual: usize, packets: Vec<(u32, u32)>) {
    let outcome = Outcome {
        error,
        actual: actual as u32,
        packets,
        bytes: one.transfer.bytes,
    };
    std::thread::spawn(move || (one.done)(outcome));
}

struct Opened(Played);

struct Going(Played, u64);

impl Begun for Going {
    fn cancel(&self) {
        let found = {
            let mut state = lock(&self.0 .0);
            let at = state.waits.iter().position(|one| one.number == self.1);
            at.and_then(|at| state.waits.remove(at))
        };
        if let Some(one) = found {
            end(one, ENOENT, 0);
        }
    }
}

impl Opened {
    /// Ends those that wait for what came back meanwhile, in their order.
    fn give(state: &mut State) {
        while !state.echo.is_empty() && !state.stands_still {
            let Some(mut one) = state.waits.pop_front() else {
                return;
            };
            let count = one.transfer.bytes.len().min(state.echo.len());
            for (to, byte) in (one.transfer.bytes.iter_mut()).zip(state.echo.drain(..count)) {
                *to = byte;
            }
            end(one, 0, count);
        }
    }

    fn control(&self, mut one: Waits, setup: [u8; 8]) {
        let mut state = lock(&self.0 .0);
        match (setup[0], setup[1]) {
            (0xc0, 1) => {
                let says = [
                    state.opens,
                    state.claimed[0].into(),
                    state.claimed[1].into(),
                ];
                let count = one.transfer.bytes.len().min(says.len());
                one.transfer.bytes[..count].copy_from_slice(&says[..count]);
                end(one, 0, count);
            }
            (0x40, 2) => {
                drop(state);
                end(one, 0, 0);
                let host = self.0.clone();
                std::thread::spawn(move || host.leave());
            }
            (0x40, 3) => {
                state.stands_still = true;
                end(one, 0, 0);
            }
            // Any other request is none of this device's, which then stands still for it.
            _ => end(one, EPIPE, 0),
        }
    }

    fn packets(state: &mut State, mut one: Waits, is_in: bool, lengths: &[u32]) {
        let (mut at, mut all, mut each) = (0, 0, Vec::new());
        for &length in lengths {
            let room = &mut one.transfer.bytes[at..at + length as usize];
            at += length as usize;
            let count = match is_in {
                true => {
                    let came = state.packets.pop_front().unwrap_or_default();
                    let count = came.len().min(room.len());
                    room[..count].copy_from_slice(&came[..count]);
                    count
                }
                false => {
                    state.packets.push_back(room.to_vec());
                    room.len()
                }
            };
            all += count;
            each.push((count as u32, 0));
        }
        end_with(one, 0, all, each);
    }
}

impl Open for Opened {
    fn claim(&self, interface: u8) -> Result<(), u32> {
        let mut state = lock(&self.0 .0);
        if state.left {
            return Err(ENODEV);
        }
        *(state.claimed.get_mut(usize::from(interface))).ok_or(EINVAL)? = true;
        Ok(())
    }

    fn release(&self, interface: u8) {
        if let Some(one) = lock(&self.0 .0).claimed.get_mut(usize::from(interface)) {
            *one = false;
        }
    }

    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32> {
        match (interface, setting) {
            (0, 0) | (1, 0..=1) => Ok(()),
            _ => Err(EINVAL),
        }
    }

    fn clear_halt(&self, endpoint: u8) -> Result<(), u32> {
        if endpoint == 0x81 {
            let mut state = lock(&self.0 .0);
            state.stands_still = false;
            Self::give(&mut state);
        }
        Ok(())
    }

    fn reset(&self) -> Result<(), u32> {
        lock(&self.0 .0).echo.clear();
        Ok(())
    }

    fn configure(&self, configuration: u8) -> Result<(), u32> {
        (configuration == 1).then_some(()).ok_or(EINVAL)
    }

    fn begin(&self, transfer: Transfer, _: Option<u8>, done: Done) -> Result<Arc<dyn Begun>, u32> {
        let mut state = lock(&self.0 .0);
        if state.left {
            return Err(ENODEV);
        }
        state.number += 1;
        let number = state.number;
        let begun = Arc::new(Going(self.0.clone(), number));
        let what = transfer.what.clone();
        let mut one = Waits {
            number,
            transfer,
            done,
        };
        match what {
            What::Control { setup } => {
                drop(state);
                self.control(one, setup);
            }
            What::Stream { endpoint: 0x01, .. } => {
                let count = one.transfer.bytes.len();
                state.echo.extend(&one.transfer.bytes);
                end(one, 0, count);
                Self::give(&mut state);
            }
            What::Stream { endpoint: 0x81, .. } if state.stands_still => end(one, EPIPE, 0),
            What::Stream { endpoint: 0x81, .. } => {
                state.waits.push_back(one);
                Self::give(&mut state);
            }
            What::Stream { endpoint: 0x82, .. } => {
                state.ticks += 1;
                let count = one.transfer.bytes.len().min(1);
                if let Some(first) = one.transfer.bytes.first_mut() {
                    *first = state.ticks;
                }
                end(one, 0, count);
            }
            What::Packets { endpoint, lengths } if endpoint & !IN == 0x03 => {
                Self::packets(&mut state, one, endpoint & IN != 0, &lengths);
            }
            _ => return Err(EINVAL),
        }
        Ok(begun)
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let mut state = lock(&self.0 .0);
        state.is_open = false;
        state.claimed = [false; 2];
    }
}

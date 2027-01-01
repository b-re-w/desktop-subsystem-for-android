//! Windows' serial ports (`GUID_DEVINTERFACE_COMPORT`): which are of adapters on USB, when one
//! comes or goes, and one that is open.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::Communication::{
    EscapeCommFunction, GetCommModemStatus, GetCommState, SetCommMask, SetCommState,
    SetCommTimeouts, WaitCommEvent, CLRBREAK, CLRDTR, CLRRTS, COMMTIMEOUTS, DCB, EV_BREAK, EV_CTS,
    EV_DSR, EV_RING, EV_RLSD, MS_CTS_ON, MS_DSR_ON, MS_RING_ON, MS_RLSD_ON, SETBREAK, SETDTR,
    SETRTS,
};
use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::{
    adapter_in, interface_in, Came, Line, Open, Parity, Port, Told, CARRIER, CTS, DSR, DTR, MOST,
    PIECE, RING, RTS, WINDOW,
};
use crate::plugged::host::{above, device_of, paths, said, Changes, DEVICE, DRIVER, LABEL, NAME};
use crate::plugged::Host;

/// The kind of device a serial port is.
const PORTS: GUID = GUID::from_u128(0x86e0d1e0_8089_11d0_9ce4_08003e301f73);
/// Windows' own driver for adapters of the modems' class.
const MODEMS: &str = "usbser";

/// The port at `path`, or `None` for one of no adapter on USB: the computer's own, or one over Bluetooth.
fn port_at(path: String) -> Option<Port> {
    let mut node = device_of(&path)?;
    let label = said(node, &LABEL).unwrap_or_default();
    let modem = said(node, &DRIVER).is_some_and(|driver| driver.eq_ignore_ascii_case(MODEMS));
    let mut interface = None;
    // The port itself, a driver's own bus, an interface, the adapter. What is above those is a hub.
    for _ in 0..4 {
        let device = said(node, &DEVICE)?;
        if let Some((vendor, product, serial)) = adapter_in(&device) {
            return Some(Port {
                vendor,
                product,
                modem,
                interface: interface.unwrap_or(0),
                name: said(node, &NAME).unwrap_or_default(),
                serial: serial.to_owned(),
                adapter: device,
                label,
                path,
            });
        }
        interface = interface.or_else(|| interface_in(&device));
        node = above(node)?;
    }
    None
}

/// This computer's ports.
pub struct Computer;

/// The same, each given as it is open, for another process to have ([`Opened::over`]).
pub struct Handles;

impl Host for Handles {
    type Item = Port;
    type Given = File;
    const MOST: usize = MOST;

    fn now(&self) -> io::Result<Vec<Port>> {
        Computer.now()
    }

    fn open(&self, port: &Port) -> io::Result<File> {
        opened(&port.path)
    }

    fn frame(shown: &[(u32, Port)]) -> Vec<u8> {
        Told::Ports(shown).frame()
    }
}

impl Host for Computer {
    type Item = Port;
    type Given = Arc<dyn Open>;
    const MOST: usize = MOST;

    fn now(&self) -> io::Result<Vec<Port>> {
        Ok(paths(&PORTS, None)?
            .into_iter()
            .filter_map(port_at)
            .collect())
    }

    fn open(&self, port: &Port) -> io::Result<Arc<dyn Open>> {
        Ok(Arc::new(Opened::over(opened(&port.path)?)?))
    }

    fn frame(shown: &[(u32, Port)]) -> Vec<u8> {
        Told::Ports(shown).frame()
    }
}

/// Calls `tell` when a port comes or goes.
pub fn follow(tell: impl Fn() + Send + Sync + 'static) -> io::Result<Changes> {
    Changes::new(PORTS, tell)
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: an event without a name, that stays set until the next operation begins.
    let made = unsafe { CreateEventW(null(), 1, 0, null()) };
    if made.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and nobody else's.
    Ok(unsafe { OwnedHandle::from_raw_handle(made) })
}

/// Something the port does in its own time. Windows writes where it says until it is done, so
/// those places stay where they are.
struct Doing<T> {
    state: Box<OVERLAPPED>,
    data: Box<T>,
    done: OwnedHandle,
    begun: bool,
}

// SAFETY: what Windows is told of is on the heap, and one thread at a time has this.
unsafe impl<T: Send> Send for Doing<T> {}

impl<T> Doing<T> {
    fn new(data: T) -> io::Result<Doing<T>> {
        let done = event()?;
        Ok(Doing {
            state: Box::default(),
            data: Box::new(data),
            done,
            begun: false,
        })
    }

    /// Begins it with `call`, which returns 0 for what did not work or is not done yet.
    fn begin(&mut self, call: impl FnOnce(&mut T, *mut OVERLAPPED) -> i32) -> io::Result<()> {
        *self.state = OVERLAPPED {
            hEvent: self.done.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        if call(&mut self.data, &mut *self.state) == 0 {
            let why = io::Error::last_os_error();
            if why.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(why);
            }
        }
        self.begun = true;
        Ok(())
    }

    /// How many bytes it was, or `None` while it is not done.
    fn end(&mut self, port: HANDLE) -> io::Result<Option<usize>> {
        const NOT_YET: i32 = windows_sys::Win32::Foundation::ERROR_IO_INCOMPLETE as i32;
        let mut length = 0;
        // SAFETY: the operation that was begun on this port.
        if unsafe { GetOverlappedResult(port, &*self.state, &mut length, 0) } == 0 {
            let why = io::Error::last_os_error();
            if why.raw_os_error() == Some(NOT_YET) {
                return Ok(None);
            }
            self.begun = false;
            return Err(why);
        }
        self.begun = false;
        Ok(Some(length as usize))
    }

    /// Takes it back, and waits until Windows has let go of its places.
    fn stop(&mut self, port: HANDLE) {
        if std::mem::take(&mut self.begun) {
            let mut length = 0;
            // SAFETY: as above.
            unsafe {
                CancelIoEx(port, &*self.state);
                GetOverlappedResult(port, &*self.state, &mut length, 1);
            }
        }
    }
}

/// What the reader waits for.
struct Reading {
    bytes: Doing<[u8; PIECE]>,
    news: Doing<u32>,
    /// What was not said yet.
    first: bool,
    left: VecDeque<Came>,
}

struct Writing {
    bytes: Doing<Vec<u8>>,
    /// What goes after those.
    waiting: Vec<u8>,
}

/// How the port is set, which one setting changes and the others keep.
struct Set {
    line: Option<Line>,
    holds: u8,
}

pub struct Opened {
    port: OwnedHandle,
    ending: OwnedHandle,
    /// Whether nothing more is to be read, and what tells the reader that this is over.
    rests: AtomicBool,
    again: OwnedHandle,
    reading: Mutex<Reading>,
    writing: Mutex<Writing>,
    set: Mutex<Set>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a call on a port returned.
fn checked(done: i32) -> io::Result<()> {
    match done {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The bits of a port's block of settings that say how it holds and heeds its lines.
fn bits(line: Option<Line>, holds: u8) -> u32 {
    /// Windows takes bytes as they are, whatever they are.
    const BINARY: u32 = 1;
    const PARITY: u32 = 1 << 1;
    const HEEDS_CTS: u32 = 1 << 2;
    const HOLDS_DTR: u32 = 1 << 4;
    const HOLDS_RTS: u32 = 1 << 12;
    const RTS_BY_ROOM: u32 = 2 << 12;
    let mut bits = BINARY;
    if holds & DTR != 0 {
        bits |= HOLDS_DTR;
    }
    if line.is_some_and(|line| line.parity != Parity::None) {
        bits |= PARITY;
    }
    bits | match line {
        Some(line) if line.flow => HEEDS_CTS | RTS_BY_ROOM,
        _ if holds & RTS != 0 => HOLDS_RTS,
        _ => 0,
    }
}

/// The port at `path`, open and as it was left. Shared with nobody, as Windows wants a port to be.
fn opened(path: &str) -> io::Result<File> {
    (OpenOptions::new().read(true).write(true))
        .share_mode(0)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(path)
}

impl Opened {
    /// A port that is open in this process, whoever opened it ([`Handles`]).
    pub fn over(port: File) -> io::Result<Opened> {
        let port = OwnedHandle::from(port);
        let handle = port.as_raw_handle();
        let opened = Opened {
            port,
            ending: event()?,
            rests: AtomicBool::new(false),
            again: event()?,
            reading: Mutex::new(Reading {
                bytes: Doing::new([0; PIECE])?,
                news: Doing::new(0)?,
                first: true,
                left: VecDeque::new(),
            }),
            writing: Mutex::new(Writing {
                bytes: Doing::new(Vec::new())?,
                waiting: Vec::new(),
            }),
            set: Mutex::new(Set {
                line: None,
                holds: 0,
            }),
        };
        // A read is done as soon as there is a byte, with all there are, and otherwise lasts for as
        // long as Windows lets one (49 days). A write lasts until the port has it all.
        let times = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: u32::MAX,
            ReadTotalTimeoutConstant: u32::MAX - 1,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        };
        // SAFETY: an open port.
        checked(unsafe { SetCommTimeouts(handle, &times) })?;
        // SAFETY: as above.
        checked(unsafe { SetCommMask(handle, EV_CTS | EV_DSR | EV_RING | EV_RLSD | EV_BREAK) })?;
        opened.apply(&lock(&opened.set))?;
        Ok(opened)
    }

    fn port(&self) -> HANDLE {
        self.port.as_raw_handle()
    }

    /// Gives the port all of `set` at once, so that a line that is held stays so.
    fn apply(&self, set: &Set) -> io::Result<()> {
        let mut block = DCB {
            DCBlength: size_of::<DCB>() as u32,
            ..DCB::default()
        };
        // SAFETY: an open port and a block of the size it says.
        checked(unsafe { GetCommState(self.port(), &mut block) })?;
        block._bitfield = bits(set.line, set.holds);
        if let Some(line) = set.line {
            block.BaudRate = line.rate;
            block.ByteSize = line.bits;
            // Two stop bits, which are one and a half after five bits of data.
            block.StopBits = match (line.two_stops, line.bits) {
                (false, _) => 0,
                (true, 5) => 1,
                (true, _) => 2,
            };
            block.Parity = line.parity as u8;
        }
        // SAFETY: as above.
        checked(unsafe { SetCommState(self.port(), &block) })
    }

    fn does(&self, what: u32) -> io::Result<()> {
        // SAFETY: an open port.
        checked(unsafe { EscapeCommFunction(self.port(), what) })
    }

    fn holds(&self) -> io::Result<u8> {
        let mut now = 0;
        // SAFETY: an open port and a value to fill.
        checked(unsafe { GetCommModemStatus(self.port(), &mut now) })?;
        let each = [
            (MS_CTS_ON, CTS),
            (MS_DSR_ON, DSR),
            (MS_RING_ON, RING),
            (MS_RLSD_ON, CARRIER),
        ];
        Ok((each.iter())
            .filter(|(bit, _)| now & bit != 0)
            .fold(0, |holds, (_, one)| holds | one))
    }

    /// Begins to write what waits, if nothing is being written.
    fn go_on(&self, writing: &mut Writing) -> io::Result<()> {
        if writing.bytes.begun || writing.waiting.is_empty() {
            return Ok(());
        }
        *writing.bytes.data = std::mem::take(&mut writing.waiting);
        let port = self.port();
        writing.bytes.begin(|bytes, state| {
            // SAFETY: bytes that stay as they are until the write is done or taken back.
            unsafe { WriteFile(port, bytes.as_ptr(), bytes.len() as u32, null_mut(), state) }
        })
    }

    /// Begins to read and to wait for news, where that is not so already.
    fn listen(&self, reading: &mut Reading) -> io::Result<()> {
        let port = self.port();
        if !reading.bytes.begun && !self.rests.load(Ordering::SeqCst) {
            reading.bytes.begin(|bytes, state| {
                // SAFETY: room that stays until the read is done or taken back.
                unsafe { ReadFile(port, bytes.as_mut_ptr(), PIECE as u32, null_mut(), state) }
            })?;
        }
        if !reading.news.begun {
            reading.news.begin(|news, state| {
                // SAFETY: a value that stays until the wait is done or taken back.
                unsafe { WaitCommEvent(port, news, state) }
            })?;
        }
        Ok(())
    }
}

impl Open for Opened {
    fn set(&self, line: Line) -> io::Result<()> {
        let mut set = lock(&self.set);
        let before = set.line.replace(line);
        // One that is not taken leaves the port, and what is kept of it, as before.
        self.apply(&set).inspect_err(|_| set.line = before)
    }

    fn hold(&self, holds: u8) -> io::Result<()> {
        let mut set = lock(&self.set);
        set.holds = holds;
        self.does(if holds & DTR != 0 { SETDTR } else { CLRDTR })?;
        // The hardware has the other line while it holds back what is not taken.
        if set.line.is_some_and(|line| line.flow) {
            return Ok(());
        }
        self.does(if holds & RTS != 0 { SETRTS } else { CLRRTS })
    }

    fn hold_down(&self, down: bool) -> io::Result<()> {
        self.does(if down { SETBREAK } else { CLRBREAK })
    }

    fn rest(&self, rests: bool) -> io::Result<()> {
        self.rests.store(rests, Ordering::SeqCst);
        if rests {
            return Ok(());
        }
        // SAFETY: an open event.
        checked(unsafe { SetEvent(self.again.as_raw_handle()) })
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut writing = lock(&self.writing);
        let on_the_way = if writing.bytes.begun {
            writing.bytes.data.len()
        } else {
            0
        };
        if on_the_way + writing.waiting.len() + bytes.len() > WINDOW {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        writing.waiting.extend_from_slice(bytes);
        self.go_on(&mut writing)
    }

    fn next(&self, into: &mut [u8]) -> io::Result<Came> {
        let mut reading = lock(&self.reading);
        let reading = &mut *reading;
        if std::mem::take(&mut reading.first) {
            return self.holds().map(Came::Holds);
        }
        let written = lock(&self.writing).bytes.done.as_raw_handle();
        loop {
            if let Some(came) = reading.left.pop_front() {
                return Ok(came);
            }
            // Before it is seen whether to read: a word that comes after this wakes the wait.
            // SAFETY: an open event.
            checked(unsafe { ResetEvent(self.again.as_raw_handle()) })?;
            self.listen(reading)?;
            let each = [
                self.ending.as_raw_handle(),
                reading.news.done.as_raw_handle(),
                written,
                reading.bytes.done.as_raw_handle(),
                self.again.as_raw_handle(),
            ];
            // SAFETY: five open handles, which live through the call.
            let first = unsafe { WaitForMultipleObjects(5, each.as_ptr(), 0, INFINITE) };
            match first.wrapping_sub(WAIT_OBJECT_0) {
                0 => return Ok(Came::End),
                1 => {
                    if reading.news.end(self.port())?.is_some() {
                        if *reading.news.data & EV_BREAK != 0 {
                            reading.left.push_back(Came::Break);
                        }
                        if *reading.news.data & !EV_BREAK != 0 {
                            reading.left.push_back(Came::Holds(self.holds()?));
                        }
                    }
                }
                2 => {
                    let mut writing = lock(&self.writing);
                    // The event stays set while nothing is written: only a write that was begun
                    // counts, and the next one begins or the event is taken back.
                    let count = match writing.bytes.begun {
                        true => writing.bytes.end(self.port())?,
                        false => None,
                    };
                    self.go_on(&mut writing)?;
                    if !writing.bytes.begun {
                        // SAFETY: an open event.
                        checked(unsafe { ResetEvent(writing.bytes.done.as_raw_handle()) })?;
                    }
                    if let Some(count) = count {
                        return Ok(Came::Written(count));
                    }
                }
                // Nothing is there where no read was begun: the event is of one that ended.
                3 if reading.bytes.begun => {
                    // None after the longest read there is.
                    if let Some(count @ 1..) = reading.bytes.end(self.port())? {
                        let count = count.min(into.len());
                        into[..count].copy_from_slice(&reading.bytes.data[..count]);
                        return Ok(Came::Bytes(count));
                    }
                }
                3 => {
                    // SAFETY: an open event.
                    checked(unsafe { ResetEvent(reading.bytes.done.as_raw_handle()) })?;
                }
                4 => {}
                _ => {
                    debug_assert_eq!(first, WAIT_FAILED);
                    return Err(io::Error::last_os_error());
                }
            }
        }
    }

    fn end(&self) {
        // SAFETY: an open event.
        unsafe { SetEvent(self.ending.as_raw_handle()) };
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let port = self.port();
        let reading = self
            .reading
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        reading.bytes.stop(port);
        reading.news.stop(port);
        let writing = self
            .writing
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        writing.bytes.stop(port);
    }
}

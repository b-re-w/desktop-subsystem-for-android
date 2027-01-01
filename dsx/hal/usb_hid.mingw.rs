//! An interface of Windows' HID driver, which programs share: what is asked of its endpoints is done by reports.
//!
//! Windows gives no program the keyboards, mice and the rest that it has for itself, and what it has for signing in
//! is for its own dialog. Neither is the guest's ([`is_the_hosts`]), nor is anything else on the same interface.
//! What is left is what its maker's programs use: instruments, panels, programmers.
//!
//! Each kind of report that an interface has is a device of its own in Windows (a collection). A report comes from
//! Windows with its number in front, also where the device has none, for which the number is 0 and is none of the
//! guest's. The report descriptor is not given to programs, so a request for it stands still.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, Mutex, Weak};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetPreparsedData, HidP_Feature, HidP_GetButtonCaps, HidP_GetCaps,
    HidP_GetValueCaps, HidP_Input, HidP_Output, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_REPORT_TYPE,
    HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_OVERLAPPED};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::usb_io::{End, Io};
use super::{lock, Part};
use crate::plugged::host::{below, paths, said, DEVICE};
use crate::usb::{
    Begun, Done, Outcome, Transfer, What, EINVAL, EIO, ENODEV, ENOENT, EOPNOTSUPP, EPIPE, IN,
};

/// What HID devices are (`GUID_DEVINTERFACE_HID`).
const COLLECTIONS: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);

/// Reports by their number without an endpoint: `IOCTL_HID_GET_FEATURE` and the three like it.
const GET_FEATURE: u32 = 0xb0192;
const SET_FEATURE: u32 = 0xb0191;
const GET_INPUT: u32 = 0xb01a2;
const SET_OUTPUT: u32 = 0xb0195;

/// How many reports are kept for a reader that is late, as Linux's own hidraw does.
const KEPT: usize = 64;

/// Whether a collection of that use is the host's own: what the user types, points and signs in with, and the keys
/// that the system hears.
pub(super) fn is_the_hosts(page: u16, usage: u16) -> bool {
    match page {
        // Pointers, mice, keyboards, keypads, the radio's switch and the power keys.
        0x01 => matches!(usage, 0x01 | 0x02 | 0x06 | 0x07 | 0x0c | 0x80),
        // Keys by themselves, the volume and media keys, and what a finger or a pen touches.
        0x07 | 0x0c | 0x0d => true,
        // FIDO.
        0xf1d0 => true,
        _ => false,
    }
}

/// A collection's use, the longest reports it has each way, and which numbers they have.
struct About {
    page: u16,
    usage: u16,
    input: usize,
    output: usize,
    feature: usize,
    /// The numbers of the reports that come, that go out, and that are asked for.
    numbers: [Vec<u8>; 3],
}

fn numbers(
    data: PHIDP_PREPARSED_DATA,
    kind: HIDP_REPORT_TYPE,
    buttons: u16,
    values: u16,
) -> Vec<u8> {
    let mut found = Vec::new();
    if buttons != 0 {
        let (mut count, mut caps) = (
            buttons,
            vec![HIDP_BUTTON_CAPS::default(); usize::from(buttons)],
        );
        // SAFETY: what Windows gave, and room for as many as is said.
        let error = unsafe { HidP_GetButtonCaps(kind, caps.as_mut_ptr(), &mut count, data) };
        if error == HIDP_STATUS_SUCCESS {
            found.extend(caps.iter().take(count.into()).map(|one| one.ReportID));
        }
    }
    if values != 0 {
        let (mut count, mut caps) = (
            values,
            vec![HIDP_VALUE_CAPS::default(); usize::from(values)],
        );
        // SAFETY: as above.
        let error = unsafe { HidP_GetValueCaps(kind, caps.as_mut_ptr(), &mut count, data) };
        if error == HIDP_STATUS_SUCCESS {
            found.extend(caps.iter().take(count.into()).map(|one| one.ReportID));
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

fn about(file: &File) -> io::Result<About> {
    let mut data: PHIDP_PREPARSED_DATA = 0;
    // SAFETY: an open device, and a value to fill.
    if !unsafe { HidD_GetPreparsedData(file.as_raw_handle(), &mut data) } {
        return Err(io::Error::last_os_error());
    }
    let mut caps = HIDP_CAPS::default();
    // SAFETY: what Windows gave just now.
    let error = unsafe { HidP_GetCaps(data, &mut caps) };
    let of = |kind, buttons, values| numbers(data, kind, buttons, values);
    let found = About {
        page: caps.UsagePage,
        usage: caps.Usage,
        input: caps.InputReportByteLength.into(),
        output: caps.OutputReportByteLength.into(),
        feature: caps.FeatureReportByteLength.into(),
        numbers: [
            of(
                HidP_Input,
                caps.NumberInputButtonCaps,
                caps.NumberInputValueCaps,
            ),
            of(
                HidP_Output,
                caps.NumberOutputButtonCaps,
                caps.NumberOutputValueCaps,
            ),
            of(
                HidP_Feature,
                caps.NumberFeatureButtonCaps,
                caps.NumberFeatureValueCaps,
            ),
        ],
    };
    // SAFETY: as above, given back once.
    unsafe { HidD_FreePreparsedData(data) };
    match error {
        HIDP_STATUS_SUCCESS => Ok(found),
        _ => Err(io::Error::other("a HID device does not say what it is")),
    }
}

/// Opens every collection of the interface `part`. Refused when one of them is the host's own, which is found out
/// without a right to read any.
pub(super) fn collections(part: u32) -> io::Result<Vec<File>> {
    let mut found = Vec::new();
    for one in below(part) {
        let name = said(one, &DEVICE).unwrap_or_default();
        found.extend(paths(&COLLECTIONS, Some(&name))?);
    }
    if found.is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    for path in &found {
        let asked = (OpenOptions::new().access_mode(0))
            .share_mode(3)
            .open(path)?;
        let is = about(&asked)?;
        if is_the_hosts(is.page, is.usage) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    (found.iter())
        .map(|path| {
            (OpenOptions::new().read(true).write(true))
                .share_mode(3)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(path)
        })
        .collect()
}

struct Collection {
    io: Arc<Io>,
    is: About,
}

struct Waits {
    number: u64,
    bytes: Vec<u8>,
    done: Done,
}

#[derive(Default)]
struct Reports {
    kept: VecDeque<Vec<u8>>,
    waits: VecDeque<Waits>,
    number: u64,
    /// Whether reports are read, which they are from the first that somebody wants on.
    reads: bool,
    /// The reads on their way, one for each collection.
    going: Vec<Arc<dyn Begun>>,
    /// Why no more come.
    over: Option<u32>,
}

/// The interface, open.
pub(super) struct Hid {
    interface: u8,
    collections: Vec<Collection>,
    reports: Arc<Mutex<Reports>>,
}

/// Ends one on a thread of its own: its `done` is for no thread that begins something.
fn end(one: Waits, error: u32, report: &[u8]) {
    let mut bytes = one.bytes;
    let count = bytes.len().min(report.len());
    bytes[..count].copy_from_slice(&report[..count]);
    let outcome = Outcome {
        error,
        actual: count as u32,
        packets: Vec::new(),
        bytes,
    };
    std::thread::spawn(move || (one.done)(outcome));
}

/// Reads the next report, and has the one behind it read at its end.
fn read(io: &Arc<Io>, length: usize, reports: &Arc<Mutex<Reports>>) -> Result<Arc<dyn Begun>, u32> {
    let (again, to): (Weak<Io>, _) = (Arc::downgrade(io), Arc::downgrade(reports));
    let ended: End = Box::new(move |error, count, bytes| {
        let Some(reports) = to.upgrade() else { return };
        {
            let mut held = lock(&reports);
            if error != 0 {
                held.over = Some(error);
                let waits: Vec<_> = held.waits.drain(..).collect();
                for one in waits {
                    end(one, error, &[]);
                }
                return;
            }
            // The number is the guest's only where the device has one.
            let from = usize::from(bytes.first() == Some(&0));
            let report = bytes.get(from..count).unwrap_or_default();
            match held.waits.pop_front() {
                Some(one) => end(one, 0, report),
                None => {
                    if held.kept.len() == KEPT {
                        held.kept.pop_front();
                    }
                    held.kept.push_back(report.to_vec());
                }
            }
            if !held.reads {
                return;
            }
        }
        let Some(io) = again.upgrade() else { return };
        let next = read(&io, length, &reports);
        let mut held = lock(&reports);
        match next {
            Ok(next) if held.reads => held.going.push(next),
            // It was let go of meanwhile.
            Ok(next) => next.cancel(),
            Err(error) => held.over = Some(error),
        }
        let most = 4 * KEPT;
        if held.going.len() > most {
            // Those that are over are nothing any more.
            let old = held.going.len() - KEPT;
            held.going.drain(..old);
        }
    });
    let file = io.file.as_raw_handle() as usize;
    io.begin(vec![0; length], ended, |room, length, overlapped| {
        // SAFETY: an open device, and room that stays until the end is told.
        unsafe { ReadFile(file as _, room, length, std::ptr::null_mut(), overlapped) }
    })
}

/// A read that waits for a report, for who takes it back.
struct Waiting(Weak<Mutex<Reports>>, u64);

impl Begun for Waiting {
    fn cancel(&self) {
        let Some(reports) = self.0.upgrade() else {
            return;
        };
        let mut held = lock(&reports);
        let at = held.waits.iter().position(|one| one.number == self.1);
        if let Some(one) = at.and_then(|at| held.waits.remove(at)) {
            end(one, ENOENT, &[]);
        }
    }
}

impl Hid {
    pub(super) fn new(interface: u8, files: Vec<File>) -> Result<Hid, u32> {
        let collections = (files.into_iter())
            .map(|file| {
                let is = about(&file).map_err(|why| super::error_of(&why))?;
                Ok(Collection {
                    io: Io::new(file)?,
                    is,
                })
            })
            .collect::<Result<_, u32>>()?;
        Ok(Hid {
            interface,
            collections,
            reports: Arc::default(),
        })
    }

    /// The collection that has the report `number` of a kind (0 for what comes, 1 for what goes out, 2 for what is
    /// asked for), and how long that kind's are.
    fn with(&self, kind: usize, number: u8) -> Option<(&Collection, usize)> {
        let length = |one: &Collection| [one.is.input, one.is.output, one.is.feature][kind];
        let has = |one: &&Collection| one.is.numbers[kind].contains(&number);
        let found = self.collections.iter().find(has).or_else(|| {
            // One without a number may have nothing that Windows names.
            (self.collections.iter())
                .find(|one| number == 0 && one.is.numbers[kind].is_empty() && length(one) != 0)
        })?;
        Some((found, length(found))).filter(|(_, length)| *length != 0)
    }

    fn waits_for_report(&self, bytes: Vec<u8>, done: Done) -> Result<Arc<dyn Begun>, u32> {
        let begins = {
            let mut held = lock(&self.reports);
            if let Some(error) = held.over {
                return Err(error);
            }
            !std::mem::replace(&mut held.reads, true)
        };
        if begins {
            for one in self.collections.iter().filter(|one| one.is.input != 0) {
                let going = read(&one.io, one.is.input, &self.reports)?;
                lock(&self.reports).going.push(going);
            }
        }
        let mut held = lock(&self.reports);
        held.number += 1;
        let number = held.number;
        let one = Waits {
            number,
            bytes,
            done,
        };
        match (held.over, held.kept.pop_front()) {
            (_, Some(report)) => end(one, 0, &report),
            (Some(error), None) => end(one, error, &[]),
            (None, None) => held.waits.push_back(one),
        }
        Ok(Arc::new(Waiting(Arc::downgrade(&self.reports), number)))
    }

    /// Whether the device's reports of a kind have numbers.
    fn is_numbered(&self, kind: usize) -> bool {
        let mut all = self
            .collections
            .iter()
            .flat_map(|one| &one.is.numbers[kind]);
        all.any(|&number| number != 0)
    }

    fn sends(&self, bytes: Vec<u8>, done: Done) -> Result<Arc<dyn Begun>, u32> {
        let is_numbered = self.is_numbered(1);
        let number = match is_numbered {
            true => *bytes.first().ok_or(EINVAL)?,
            false => 0,
        };
        let (one, length) = self.with(1, number).ok_or(EPIPE)?;
        let report = report_of(is_numbered, &bytes, length).ok_or(EINVAL)?;
        let ended = ends_with(bytes, done);
        let file = one.io.file.as_raw_handle() as usize;
        (one.io).begin(report, ended, |room, length, overlapped| {
            // SAFETY: an open device, and a report that stays until the end is told.
            unsafe { WriteFile(file as _, room, length, std::ptr::null_mut(), overlapped) }
        })
    }

    /// A request of the class's own.
    fn control(&self, setup: [u8; 8], bytes: Vec<u8>, done: Done) -> Result<Arc<dyn Begun>, u32> {
        let (number, kind) = (setup[2], setup[3]);
        let (what, kind) = match (setup[0], setup[1], kind) {
            (0xa1, 0x01, 1) => (GET_INPUT, 0),
            (0xa1, 0x01, 3) => (GET_FEATURE, 2),
            (0x21, 0x09, 2) => (SET_OUTPUT, 1),
            (0x21, 0x09, 3) => (SET_FEATURE, 2),
            // How often a report that says nothing new comes is Windows' to say, and it wants none.
            (0x21, 0x0a, _) => {
                let waits = Waits {
                    number: 0,
                    bytes,
                    done,
                };
                end(waits, 0, &[]);
                return Ok(Arc::new(Waiting(Weak::new(), 0)));
            }
            _ => return Err(EPIPE),
        };
        let (one, length) = self.with(kind, number).ok_or(EPIPE)?;
        let is_in = setup[0] & IN != 0;
        let file = one.io.file.as_raw_handle() as usize;
        if !is_in {
            let report = report_of(number != 0, &bytes, length).ok_or(EINVAL)?;
            let ended = ends_with(bytes, done);
            return (one.io).begin(report, ended, |room, length, overlapped| {
                // SAFETY: as in `sends`; nothing comes back.
                unsafe {
                    DeviceIoControl(
                        file as _,
                        what,
                        room.cast(),
                        length,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        overlapped,
                    )
                }
            });
        }
        let mut room = vec![0; length];
        room[0] = number;
        let ended: End = Box::new(move |error, count, report| {
            // Where there is no number Windows counts what the device gave, and not the 0 before it.
            let from = usize::from(number == 0);
            let report = report.get(from..(from + count).min(report.len()));
            let mut bytes = bytes;
            let report = report.unwrap_or_default();
            let count = bytes.len().min(report.len());
            bytes[..count].copy_from_slice(&report[..count]);
            done(Outcome {
                error,
                actual: if error == 0 { count as u32 } else { 0 },
                packets: Vec::new(),
                bytes,
            });
        });
        (one.io).begin(room, ended, |room, length, overlapped| {
            // SAFETY: an open device, and the same room both ways, which stays until the end is told.
            unsafe {
                DeviceIoControl(
                    file as _,
                    what,
                    room.cast(),
                    length,
                    room.cast(),
                    length,
                    std::ptr::null_mut(),
                    overlapped,
                )
            }
        })
    }
}

/// What the guest sends as Windows wants it: with a number in front, and as long as the longest of its kind. `None`
/// for what is longer.
fn report_of(is_numbered: bool, bytes: &[u8], length: usize) -> Option<Vec<u8>> {
    let from = usize::from(!is_numbered);
    let mut report = vec![0; length];
    (report.get_mut(from..from + bytes.len())?).copy_from_slice(bytes);
    Some(report)
}

/// All of `bytes` went out, or none did.
fn ends_with(bytes: Vec<u8>, done: Done) -> End {
    Box::new(move |error, _, _| {
        let actual = if error == 0 { bytes.len() as u32 } else { 0 };
        done(Outcome {
            error,
            actual,
            packets: Vec::new(),
            bytes,
        });
    })
}

impl Part for Hid {
    fn takes_all(&self) -> bool {
        false
    }

    fn has(&self, interface: u8) -> bool {
        interface == self.interface
    }

    fn alternate(&self, _: u8, setting: u8) -> Result<(), u32> {
        (setting == 0).then_some(()).ok_or(EINVAL)
    }

    /// The reports go on by themselves.
    fn clear_halt(&self, _: u8, _: u8) -> Result<(), u32> {
        Ok(())
    }

    fn begin(
        self: Arc<Self>,
        transfer: Transfer,
        _: u8,
        done: Done,
    ) -> Result<Arc<dyn Begun>, u32> {
        match transfer.what {
            What::Control { setup } => self.control(setup, transfer.bytes, done),
            What::Stream { endpoint, .. } if endpoint & IN != 0 => {
                self.waits_for_report(transfer.bytes, done)
            }
            What::Stream { .. } => self.sends(transfer.bytes, done),
            What::Packets { .. } => Err(EOPNOTSUPP),
        }
    }
}

impl Drop for Hid {
    fn drop(&mut self) {
        let (going, waits) = {
            let mut held = lock(&self.reports);
            held.reads = false;
            held.over.get_or_insert(ENODEV);
            (
                std::mem::take(&mut held.going),
                std::mem::take(&mut held.waits),
            )
        };
        for one in waits {
            end(one, EIO, &[]);
        }
        for one in going {
            one.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a kernel's process that somebody else has the better of could want most.
    #[test]
    fn x_fr7_what_the_user_types_points_and_signs_in_with_is_never_the_guests() {
        for (page, usage) in [
            (0x01, 0x01),
            (0x01, 0x02),
            (0x01, 0x06),
            (0x01, 0x07),
            (0x01, 0x0c),
            (0x01, 0x80),
            (0x07, 0x00),
            (0x0c, 0x01),
            (0x0d, 0x04),
            (0x0d, 0x05),
            (0xf1d0, 0x01),
        ] {
            assert!(is_the_hosts(page, usage), "{page:#x}:{usage:#x}");
        }
        // A maker's own, a joystick, a scale and a power supply.
        for (page, usage) in [
            (0xff00, 0x01),
            (0xffab, 0x06),
            (0x01, 0x04),
            (0x8d, 1),
            (0x84, 4),
        ] {
            assert!(!is_the_hosts(page, usage), "{page:#x}:{usage:#x}");
        }
    }

    /// Each HID device of this computer that is the host's own is refused with everything on its interface, and nothing
    /// of any is read or written.
    #[test]
    fn x_fr7_no_interface_with_a_keyboard_or_a_mouse_of_this_computer_is_opened() {
        for path in paths(&COLLECTIONS, None).unwrap() {
            let Ok(asked) = (OpenOptions::new().access_mode(0))
                .share_mode(3)
                .open(&path)
            else {
                continue;
            };
            let is = about(&asked).unwrap();
            let node = crate::plugged::host::device_of(&path).unwrap();
            let part = crate::plugged::host::above(node).unwrap();
            if is_the_hosts(is.page, is.usage) {
                assert!(collections(part).is_err(), "{path}");
            }
        }
    }

    #[test]
    fn x_fr7_a_report_has_its_number_in_front_for_windows() {
        assert_eq!(report_of(false, b"ab", 5), Some(b"\0ab\0\0".to_vec()));
        assert_eq!(report_of(true, b"\x02ab", 5), Some(b"\x02ab\0\0".to_vec()));
        assert_eq!(report_of(false, b"abcde", 5), None);
        assert_eq!(report_of(true, b"", 1), Some(vec![0]));
    }
}

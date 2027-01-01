//! Windows' devices on USB: which there are and what their descriptors say, as their hubs have it, and one
//! that is open through WinUSB (`winusb.sys`), the driver that Windows has for programs.
//!
//! Windows lets a program use a device, or one function of a device with several, when that driver has it, and
//! shares what its HID driver has (`usb_hid.mingw.rs`). All others it refuses, as their own drivers have them, and
//! they are busy for the guest. A hub gives the
//! descriptors of what is plugged into it to any program of the user's, for which no device is opened.

use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Open_DevNode_Key, RegDisposition_OpenExisting, CM_REGISTRY_HARDWARE, CR_SUCCESS,
};
use windows_sys::Win32::Devices::Properties::DEVPKEY_Device_Address;
use windows_sys::Win32::Devices::Usb::{
    WinUsb_ControlTransfer, WinUsb_Free, WinUsb_GetAssociatedInterface, WinUsb_Initialize,
    WinUsb_QueryPipeEx, WinUsb_ReadIsochPipeAsap, WinUsb_ReadPipe, WinUsb_RegisterIsochBuffer,
    WinUsb_ResetPipe, WinUsb_SetCurrentAlternateSetting, WinUsb_SetPipePolicy,
    WinUsb_UnregisterIsochBuffer, WinUsb_WriteIsochPipeAsap, WinUsb_WritePipe,
    GUID_DEVINTERFACE_USB_HUB, IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION,
    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, SHORT_PACKET_TERMINATE,
    USBD_ISO_PACKET_DESCRIPTOR, USB_DESCRIPTOR_REQUEST, USB_NODE_CONNECTION_INFORMATION_EX,
    WINUSB_INTERFACE_HANDLE, WINUSB_PIPE_INFORMATION_EX, WINUSB_SETUP_PACKET,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
    ERROR_GEN_FAILURE, ERROR_INVALID_PARAMETER, ERROR_NO_SUCH_DEVICE, ERROR_OPERATION_ABORTED,
    ERROR_SEM_TIMEOUT, ERROR_SHARING_VIOLATION, ERROR_SUCCESS,
};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, KEY_READ, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::{
    Begun, Device, Done, Open, Outcome, Text, Transfer, What, EBUSY, EINVAL, EIO, ENODEV, ENOENT,
    EOPNOTSUPP, EPIPE, EPROTO, ESHUTDOWN, IN, MOST,
};
use crate::plugged::host::{
    above, below, device_of, number, paths, said, wide, Changes, DEVICE, DRIVER, NAME,
};
use crate::plugged::Host;
use crate::serial::{adapter_in, interface_in};

#[path = "usb_hid.mingw.rs"]
mod usb_hid;
#[path = "usb_io.mingw.rs"]
mod usb_io;

/// Every device on USB (`GUID_DEVINTERFACE_USB_DEVICE`), which has a path of this kind beside that of its driver's.
const DEVICES: GUID = GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed);
/// The driver for programs.
const FOR_PROGRAMS: &str = "WinUSB";
/// The driver for devices that people use, of which programs share those that Windows does not have for itself.
const FOR_REPORTS: &str = "HidUsb";

/// The kernel's number for a time that is over.
const ETIMEDOUT: u32 = 110;
/// Of a packet: it was longer than the guest had room for, and its turn never came.
const EOVERFLOW: u32 = 75;
const EXDEV: u32 = 18;
/// What Windows says of a packet whose turn never came (`USBD_STATUS_ISO_NOT_ACCESSED_BY_HW`).
const NOT_ACCESSED: i32 = 0xc002_0000_u32 as i32;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/* What there is. */

/// The hub at `path`, to be asked and for nothing else.
struct Hub(File);

impl Hub {
    fn at(path: &str) -> io::Result<Hub> {
        // A hub answers whoever may write to it, and nothing is written.
        (OpenOptions::new().write(true))
            .share_mode(3)
            .open(path)
            .map(Hub)
    }

    /// Asks with what `bytes` has, which the answer takes the place of. How long that is.
    fn ask(&self, what: u32, bytes: &mut [u8]) -> io::Result<usize> {
        let (length, mut got) = (bytes.len() as u32, 0);
        let at = bytes.as_mut_ptr().cast();
        // SAFETY: an open hub, and room of the length that is said, both ways.
        let done = unsafe {
            DeviceIoControl(
                self.0.as_raw_handle(),
                what,
                at,
                length,
                at,
                length,
                &mut got,
                null_mut(),
            )
        };
        match done {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(got as usize),
        }
    }

    /// The descriptor `index` of `kind` that the device at `port` has, as far as `length`.
    fn descriptor(
        &self,
        port: u32,
        kind: u8,
        index: u8,
        language: u16,
        length: u16,
    ) -> io::Result<Vec<u8>> {
        const HEAD: usize = offset_of!(USB_DESCRIPTOR_REQUEST, Data);
        let mut bytes = vec![0; HEAD + usize::from(length)];
        bytes[..4].copy_from_slice(&port.to_le_bytes());
        // The setup packet, whose first two the hub has for itself.
        bytes[6..8].copy_from_slice(&[index, kind]);
        bytes[8..10].copy_from_slice(&language.to_le_bytes());
        bytes[10..12].copy_from_slice(&length.to_le_bytes());
        let got = self.ask(IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, &mut bytes)?;
        Ok(bytes.get(HEAD..got).unwrap_or_default().to_vec())
    }
}

/// The configuration that a device is in, its speed, and its descriptor.
fn connection(hub: &Hub, port: u32) -> io::Result<(u8, u8, Vec<u8>)> {
    const DESCRIPTOR: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, DeviceDescriptor);
    const SPEED: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, Speed);
    const VALUE: usize = offset_of!(
        USB_NODE_CONNECTION_INFORMATION_EX,
        CurrentConfigurationValue
    );
    // With room for the pipes that a device may have open.
    let mut bytes = vec![0; size_of::<USB_NODE_CONNECTION_INFORMATION_EX>() + 30 * 12];
    bytes[..4].copy_from_slice(&port.to_le_bytes());
    hub.ask(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, &mut bytes)?;
    // Windows counts from 0 what the kernel counts from 1.
    let speed = match bytes[SPEED] {
        0 => 1,
        1 => 2,
        // A hub says high of what is faster, and the device that it is of USB 3.
        2 if bytes[DESCRIPTOR + 3] < 3 => 3,
        _ => 5,
    };
    Ok((
        bytes[VALUE],
        speed,
        bytes[DESCRIPTOR..DESCRIPTOR + 18].to_vec(),
    ))
}

/// The texts that `descriptors` names, in the first language that the device has.
fn texts(hub: &Hub, port: u32, descriptors: &[u8]) -> Vec<Text> {
    let Ok(languages) = hub.descriptor(port, 3, 0, 0, 255) else {
        return Vec::new();
    };
    let Some(&[low, high]) = languages.get(2..4) else {
        return Vec::new();
    };
    let language = u16::from_le_bytes([low, high]);
    let mut indexes: Vec<u8> = super::descriptors(descriptors)
        .filter_map(|(kind, one)| match kind {
            1 => one.get(14..17),
            2 => one.get(6..7),
            4 => one.get(8..9),
            _ => None,
        })
        .flatten()
        .copied()
        .filter(|&index| index != 0)
        .collect();
    indexes.sort_unstable();
    indexes.dedup();
    let mut found = vec![Text {
        index: 0,
        language: 0,
        descriptor: languages,
    }];
    found.extend(indexes.into_iter().filter_map(|index| {
        let descriptor = hub.descriptor(port, 3, index, language, 255).ok()?;
        (descriptor.len() > 2).then_some(Text {
            index,
            language,
            descriptor,
        })
    }));
    found
}

/// What the hub that `node` is below says of it.
fn described(node: u32, place: &str) -> io::Result<Device> {
    let missing = |what: &str| io::Error::other(format!("{place}: no {what}"));
    let port = number(node, &DEVPKEY_Device_Address).ok_or_else(|| missing("port"))?;
    let hub = above(node).and_then(|hub| said(hub, &DEVICE));
    let hub = hub.ok_or_else(|| missing("hub"))?;
    let path = paths(&GUID_DEVINTERFACE_USB_HUB, Some(&hub))?;
    let hub = Hub::at(path.first().ok_or_else(|| missing("path of its hub"))?)?;
    let (configuration, speed, mut descriptors) = connection(&hub, port)?;
    let count = descriptors[17];
    for index in 0..count {
        // Its head says how long the whole is. One that a device does not give is left out.
        let whole = hub
            .descriptor(port, 2, index, 0, 9)
            .ok()
            .filter(|it| it.len() == 9)
            .and_then(|head| {
                let length = u16::from_le_bytes([head[2], head[3]]);
                hub.descriptor(port, 2, index, 0, length).ok()
            });
        descriptors.extend(whole.unwrap_or_default());
    }
    let texts = texts(&hub, port, &descriptors);
    Ok(Device {
        place: place.to_owned(),
        speed,
        configuration,
        descriptors,
        texts,
    })
}

/// What is known of a device that its hub says nothing of: its numbers, which its name has, and its own name. So a
/// serial port that is of it has its adapter all the same.
fn named(node: u32, place: &str) -> Option<Device> {
    let (vendor, product, serial) = adapter_in(place)?;
    let text = |index, says: &str| {
        let units: Vec<u8> = says
            .encode_utf16()
            .take(126)
            .flat_map(u16::to_le_bytes)
            .collect();
        let descriptor = [&[units.len() as u8 + 2, 3][..], &units].concat();
        Text {
            index,
            language: 0x409,
            descriptor,
        }
    };
    let name = said(node, &NAME).unwrap_or_default();
    let mut texts = vec![Text {
        index: 0,
        language: 0,
        descriptor: vec![4, 3, 9, 4],
    }];
    let has_name = u8::from(!name.is_empty());
    let has_serial = u8::from(!serial.is_empty());
    if has_name == 1 {
        texts.push(text(2, &name));
    }
    if has_serial == 1 {
        texts.push(text(3, serial));
    }
    let mut descriptors = vec![18, 1, 0, 2, 0, 0, 0, 64];
    descriptors.extend(vendor.to_le_bytes());
    descriptors.extend(product.to_le_bytes());
    descriptors.extend([0, 0, 0, 2 * has_name, 3 * has_serial, 0]);
    Some(Device {
        place: place.to_owned(),
        speed: 2,
        configuration: 0,
        descriptors,
        texts,
    })
}

/// What was read of the devices that are there still. A device is asked once, when it comes.
#[derive(Default)]
struct Known(Mutex<Vec<Device>>);

impl Known {
    fn now(&self) -> io::Result<Vec<Device>> {
        let mut known = lock(&self.0);
        let found = paths(&DEVICES, None)?
            .iter()
            .filter_map(|path| {
                let node = device_of(path)?;
                let place = said(node, &DEVICE)?;
                // One whose place is another's now is another device, by its serial number or its port.
                if let Some(one) = known.iter().find(|one| one.place == place) {
                    return Some(one.clone());
                }
                described(node, &place)
                    .map_err(|why| eprintln!("usb: a device is known by its name alone: {why}"))
                    .ok()
                    .or_else(|| named(node, &place))
            })
            .collect::<Vec<_>>();
        known.clone_from(&found);
        Ok(found)
    }
}

/// Calls `tell` when a device comes or goes.
pub fn follow(tell: impl Fn() + Send + Sync + 'static) -> io::Result<Changes> {
    Changes::new(DEVICES, tell)
}

/* Which path a function has. */

/// The kinds that the maker's file, or the device itself, gives a device that Windows' driver for programs has.
fn kinds_of(node: u32) -> Vec<GUID> {
    let mut key = null_mut();
    // SAFETY: a device that was found, and a value to fill.
    let error = unsafe {
        CM_Open_DevNode_Key(
            node,
            KEY_READ,
            0,
            RegDisposition_OpenExisting,
            &mut key,
            CM_REGISTRY_HARDWARE,
        )
    };
    if error != CR_SUCCESS {
        return Vec::new();
    }
    let mut found = Vec::new();
    for name in ["DeviceInterfaceGUIDs", "DeviceInterfaceGUID"] {
        let (name, mut buffer) = (wide(name), [0u16; 512]);
        let mut length = size_of_val(&buffer) as u32;
        // SAFETY: an open key, a name with its end, and room for as many bytes as is said.
        let error = unsafe {
            RegGetValueW(
                key,
                null(),
                name.as_ptr(),
                RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ,
                null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut length,
            )
        };
        if error == ERROR_SUCCESS {
            let used = &buffer[..(length as usize / 2).min(buffer.len())];
            let each = used.split(|&letter| letter == 0);
            found.extend(each.filter_map(|one| guid_in(&String::from_utf16_lossy(one))));
        }
    }
    // SAFETY: opened above, and closed once.
    unsafe { RegCloseKey(key) };
    found
}

fn guid_in(text: &str) -> Option<GUID> {
    let digits: String = (text.strip_prefix('{')?.strip_suffix('}')?)
        .chars()
        .filter(|letter| *letter != '-')
        .collect();
    (digits.len() == 32)
        .then(|| u128::from_str_radix(&digits, 16).ok())?
        .map(GUID::from_u128)
}

/// A part of a device that one driver of Windows' has, open: its first interface, and by what it is used.
pub struct Function {
    pub first: u8,
    pub by: By,
}

pub enum By {
    /// Windows' driver for programs.
    Programs(File),
    /// The HID driver, which has a file for each collection.
    Reports(Vec<File>),
}

/// Opens the function of the device `place` that has `interface`, or any that can be opened for a request to the device
/// itself. One that another driver has is refused, and so is what the user types, points or signs in with.
pub fn function(place: &str, interface: Option<u8>) -> io::Result<Function> {
    let node = crate::plugged::host::located(place).ok_or(io::ErrorKind::NotFound)?;
    // A device with one function is the function. Others have them below, each called by its first interface.
    let mut parts: Vec<(u8, u32)> = (below(node).into_iter())
        .filter_map(|part| Some((interface_in(&said(part, &DEVICE)?)?, part)))
        .collect();
    if parts.is_empty() {
        parts.push((0, node));
    }
    parts.sort_unstable();
    if let Some(interface) = interface {
        let of = parts.iter().rfind(|(first, _)| *first <= interface);
        parts = of.copied().into_iter().collect();
    }
    let mut refused = io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32);
    for (first, part) in parts {
        let driver = said(part, &DRIVER).unwrap_or_default();
        if driver.eq_ignore_ascii_case(FOR_REPORTS) && interface.is_some() {
            let by = By::Reports(usb_hid::collections(part)?);
            return Ok(Function { first, by });
        }
        if !driver.eq_ignore_ascii_case(FOR_PROGRAMS) {
            continue;
        }
        let name = said(part, &DEVICE).unwrap_or_default();
        for kind in kinds_of(part).into_iter().chain([DEVICES]) {
            for path in paths(&kind, Some(&name))? {
                match opened(&path) {
                    Ok(file) => {
                        let by = By::Programs(file);
                        return Ok(Function { first, by });
                    }
                    Err(why) => refused = why,
                }
            }
        }
    }
    Err(refused)
}

fn opened(path: &str) -> io::Result<File> {
    (OpenOptions::new().read(true).write(true))
        // As WinUSB wants a device to be opened. It gives one to one program at a time all the same.
        .share_mode(3)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(path)
}

/// This computer's devices.
#[derive(Default)]
pub struct Computer(Known);

impl Host for Computer {
    type Item = Device;
    type Given = Arc<dyn Open>;
    const MOST: usize = MOST;

    fn now(&self) -> io::Result<Vec<Device>> {
        self.0.now()
    }

    fn open(&self, device: &Device) -> io::Result<Arc<dyn Open>> {
        let place = device.place.clone();
        Ok(Arc::new(Opened::new(move |interface| {
            function(&place, interface).map_err(|why| error_of(&why))
        })))
    }

    fn frame(shown: &[(u32, Device)]) -> Vec<u8> {
        super::frame(shown)
    }
}

/* One that is open. */

/// The kernel's number for an error of Windows'.
fn numbered(error: u32) -> u32 {
    match error {
        ERROR_SUCCESS => 0,
        ERROR_OPERATION_ABORTED => ENOENT,
        // The device said no, by standing still.
        ERROR_GEN_FAILURE => EPIPE,
        ERROR_SEM_TIMEOUT => ETIMEDOUT,
        ERROR_BAD_COMMAND | ERROR_DEVICE_NOT_CONNECTED | ERROR_NO_SUCH_DEVICE => ESHUTDOWN,
        ERROR_FILE_NOT_FOUND => ENODEV,
        ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION => EBUSY,
        ERROR_INVALID_PARAMETER => EINVAL,
        _ => EPROTO,
    }
}

/// The same of what a call gave back.
pub fn error_of(why: &io::Error) -> u32 {
    match why.raw_os_error() {
        Some(error) => numbered(error as u32),
        None if why.kind() == io::ErrorKind::NotFound => ENODEV,
        None => EIO,
    }
}

fn checked(done: i32) -> Result<(), u32> {
    match done {
        0 => Err(error_of(&io::Error::last_os_error())),
        _ => Ok(()),
    }
}

/// A function of a device that is open, whichever driver of Windows' it is by.
trait Part: Send + Sync {
    /// Whether requests to the device itself can go by this.
    fn takes_all(&self) -> bool;
    fn has(&self, interface: u8) -> bool;
    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32>;
    fn clear_halt(&self, interface: u8, endpoint: u8) -> Result<(), u32>;
    /// As [`Open::begin`], for an interface that this has.
    fn begin(
        self: Arc<Self>,
        transfer: Transfer,
        interface: u8,
        done: Done,
    ) -> Result<Arc<dyn Begun>, u32>;
}

/// One by the driver for programs.
struct Programs {
    first: u8,
    /// Each interface's, the first one's first.
    interfaces: Mutex<Vec<(u8, usize)>>,
    /// The setting of each that is not in its first.
    settings: Mutex<Vec<(u8, u8)>>,
    io: Arc<usb_io::Io>,
}

impl Programs {
    fn new(first: u8, file: File) -> Result<Programs, u32> {
        let io = usb_io::Io::new(file)?;
        let mut handle: WINUSB_INTERFACE_HANDLE = null_mut();
        // SAFETY: an open file, which stays as long as what is made of it.
        checked(unsafe { WinUsb_Initialize(io.file.as_raw_handle(), &mut handle) })?;
        Ok(Programs {
            first,
            interfaces: Mutex::new(vec![(first, handle as usize)]),
            settings: Mutex::default(),
            io,
        })
    }

    fn handle(&self, wanted: u8) -> Result<WINUSB_INTERFACE_HANDLE, u32> {
        let mut interfaces = lock(&self.interfaces);
        if let Some((_, handle)) = interfaces.iter().find(|(number, _)| *number == wanted) {
            return Ok(*handle as _);
        }
        let first = interfaces[0].1 as WINUSB_INTERFACE_HANDLE;
        let index = wanted.checked_sub(self.first + 1).ok_or(ENOENT)?;
        let mut handle = null_mut();
        // SAFETY: a handle that is open, and a value to fill.
        checked(unsafe { WinUsb_GetAssociatedInterface(first, index, &mut handle) })?;
        interfaces.push((wanted, handle as usize));
        Ok(handle)
    }

    /// How many bytes an isochronous endpoint has room for each time that it is its turn.
    fn room_of(&self, interface: u8, endpoint: u8) -> Result<u32, u32> {
        let handle = self.handle(interface)?;
        let settings = lock(&self.settings);
        let setting = settings.iter().find(|(number, _)| *number == interface);
        let setting = setting.map_or(0, |(_, setting)| *setting);
        for index in 0..=30 {
            let mut pipe = WINUSB_PIPE_INFORMATION_EX::default();
            // SAFETY: a handle that is open, and a value to fill.
            checked(unsafe { WinUsb_QueryPipeEx(handle, setting, index, &mut pipe) })
                .map_err(|_| ENOENT)?;
            if pipe.PipeId == endpoint {
                return match pipe.MaximumBytesPerInterval {
                    0 => Err(EINVAL),
                    room => Ok(room),
                };
            }
        }
        Err(ENOENT)
    }

    /// Windows has each packet in a place as long as the longest, and wants as many of them as whole milliseconds
    /// have. What goes out it cuts into full packets, so only the last may be shorter.
    fn packets(
        self: Arc<Self>,
        interface: u8,
        endpoint: u8,
        lengths: Vec<u32>,
        bytes: Vec<u8>,
        done: Done,
    ) -> Result<Arc<dyn Begun>, u32> {
        let handle = self.handle(interface)?;
        let room = self.room_of(interface, endpoint)?;
        let is_in = endpoint & IN != 0;
        let all: u32 = lengths.iter().sum();
        let full = lengths.len().saturating_sub(1);
        if !is_in
            && (lengths[..full].iter().any(|&one| one != room) || all > room * lengths.len() as u32)
        {
            return Err(EOPNOTSUPP);
        }
        let mut buffer = match is_in {
            true => vec![0; lengths.len() * room as usize],
            false => bytes[..all as usize].to_vec(),
        };
        let mut registered = null_mut();
        // SAFETY: a handle that is open, and room that stays where it is until the end, which lets go of this first.
        checked(unsafe {
            WinUsb_RegisterIsochBuffer(
                handle,
                endpoint,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut registered,
            )
        })?;
        let registered = Registered(registered as usize, Arc::clone(&self));
        // Windows writes here what each packet came to, until the end.
        let mut each = vec![USBD_ISO_PACKET_DESCRIPTOR::default(); lengths.len()];
        let (each_at, count) = (each.as_mut_ptr() as usize, each.len() as u32);
        let buffer_at = registered.0;
        let ended: usb_io::End = Box::new(move |error, _, buffer| {
            drop(registered);
            done(outcome_of(error, &lengths, &each, is_in, &buffer, bytes));
        });
        (self.io).begin(buffer, ended, |_, length, overlapped| {
            let begin = |goes_on| {
                // SAFETY: registered above, with room for as many packets, and all of it stays until the end.
                unsafe {
                    match is_in {
                        true => WinUsb_ReadIsochPipeAsap(
                            buffer_at as _,
                            0,
                            length,
                            goes_on,
                            count,
                            each_at as _,
                            overlapped,
                        ),
                        false => WinUsb_WriteIsochPipeAsap(
                            buffer_at as _,
                            0,
                            length,
                            goes_on,
                            overlapped,
                        ),
                    }
                }
            };
            // Right behind the transfer before it, or as the first where there is none to follow.
            let done = begin(1);
            let error = io::Error::last_os_error().raw_os_error();
            match done == 0 && error == Some(ERROR_INVALID_PARAMETER as i32) {
                true => begin(0),
                false => done,
            }
        })
    }
}

/// Room that Windows has for isochronous packets, and who has the endpoint they are for.
struct Registered(usize, #[allow(dead_code)] Arc<Programs>);

impl Drop for Registered {
    fn drop(&mut self) {
        // SAFETY: registered once, and nothing of it is on its way any more.
        unsafe { WinUsb_UnregisterIsochBuffer(self.0 as _) };
    }
}

/// What became of packets of `lengths`. Those that came are put where the guest wants each, behind one another.
fn outcome_of(
    error: u32,
    lengths: &[u32],
    each: &[USBD_ISO_PACKET_DESCRIPTOR],
    is_in: bool,
    buffer: &[u8],
    mut bytes: Vec<u8>,
) -> Outcome {
    let (mut at, mut actual) = (0usize, 0);
    let packets = (lengths.iter().zip(each))
        .map(|(&length, packet)| {
            let place = at;
            at += length as usize;
            if !is_in || error != 0 {
                let count = if error == 0 { length } else { 0 };
                actual += count;
                return (count, error);
            }
            let why = match packet.Status {
                0 if packet.Length > length => EOVERFLOW,
                0 => 0,
                NOT_ACCESSED => EXDEV,
                _ => EPROTO,
            };
            let count = packet.Length.min(length);
            let from = buffer.get(packet.Offset as usize..).unwrap_or_default();
            let count = (count as usize).min(from.len());
            bytes[place..place + count].copy_from_slice(&from[..count]);
            actual += count as u32;
            (count as u32, why)
        })
        .collect();
    Outcome {
        error,
        actual,
        packets,
        bytes,
    }
}

impl Part for Programs {
    fn takes_all(&self) -> bool {
        true
    }

    fn has(&self, interface: u8) -> bool {
        self.handle(interface).is_ok()
    }

    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32> {
        let handle = self.handle(interface)?;
        // SAFETY: a handle that is open.
        checked(unsafe { WinUsb_SetCurrentAlternateSetting(handle, setting) })?;
        let mut settings = lock(&self.settings);
        settings.retain(|(number, _)| *number != interface);
        settings.push((interface, setting));
        Ok(())
    }

    fn clear_halt(&self, interface: u8, endpoint: u8) -> Result<(), u32> {
        let handle = self.handle(interface)?;
        // SAFETY: as above. An interface without the endpoint refuses.
        checked(unsafe { WinUsb_ResetPipe(handle, endpoint) })
    }

    fn begin(
        self: Arc<Self>,
        transfer: Transfer,
        interface: u8,
        done: Done,
    ) -> Result<Arc<dyn Begun>, u32> {
        let handle = self.handle(interface)?;
        let what = match transfer.what {
            What::Packets { endpoint, lengths } => {
                return self.packets(interface, endpoint, lengths, transfer.bytes, done);
            }
            what => what,
        };
        if let What::Stream {
            endpoint,
            ends_short,
        } = what
        {
            if endpoint & IN == 0 {
                let set = u8::from(ends_short);
                // SAFETY: a handle that is open, and a value of the length that is said.
                checked(unsafe {
                    WinUsb_SetPipePolicy(
                        handle,
                        endpoint,
                        SHORT_PACKET_TERMINATE,
                        1,
                        (&raw const set).cast(),
                    )
                })?;
            }
        }
        // The handle is there until the end was told.
        let keeps = Arc::clone(&self);
        let ended: usb_io::End = Box::new(move |error, count, bytes| {
            done(Outcome {
                error,
                actual: count as u32,
                packets: Vec::new(),
                bytes,
            });
            drop(keeps);
        });
        (self.io).begin(transfer.bytes, ended, |room, length, overlapped| {
            // SAFETY: a handle that is open, and room that stays until the end is told.
            unsafe {
                match what {
                    What::Control { setup } => WinUsb_ControlTransfer(
                        handle,
                        WINUSB_SETUP_PACKET {
                            RequestType: setup[0],
                            Request: setup[1],
                            Value: u16::from_le_bytes([setup[2], setup[3]]),
                            Index: u16::from_le_bytes([setup[4], setup[5]]),
                            Length: u16::from_le_bytes([setup[6], setup[7]]),
                        },
                        room,
                        length,
                        null_mut(),
                        overlapped,
                    ),
                    What::Stream { endpoint, .. } if endpoint & IN != 0 => {
                        WinUsb_ReadPipe(handle, endpoint, room, length, null_mut(), overlapped)
                    }
                    What::Stream { endpoint, .. } | What::Packets { endpoint, .. } => {
                        WinUsb_WritePipe(handle, endpoint, room, length, null_mut(), overlapped)
                    }
                }
            }
        })
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        // The first one's handle last: the others are of it.
        for (_, handle) in lock(&self.interfaces).drain(..).rev() {
            // SAFETY: each transfer holds this until its end was told, so none is on its way.
            unsafe { WinUsb_Free(handle as _) };
        }
    }
}

/// Opens the function with an interface, or any.
type Functions = Box<dyn Fn(Option<u8>) -> Result<Function, u32> + Send + Sync>;

/// A device whose functions are opened as the guest comes to use them.
pub struct Opened {
    functions: Functions,
    /// One for requests to the device itself, where no interface is claimed: its first interface.
    any: Mutex<Option<(u8, Arc<dyn Part>)>>,
    /// Which function each interface that is claimed is of.
    claimed: Mutex<Vec<(u8, Arc<dyn Part>)>>,
}

impl Opened {
    pub fn new(
        functions: impl Fn(Option<u8>) -> Result<Function, u32> + Send + Sync + 'static,
    ) -> Opened {
        Opened {
            functions: Box::new(functions),
            any: Mutex::default(),
            claimed: Mutex::default(),
        }
    }

    fn open(&self, interface: Option<u8>) -> Result<(u8, Arc<dyn Part>), u32> {
        let Function { first, by } = (self.functions)(interface)?;
        Ok((
            first,
            match by {
                By::Programs(file) => Arc::new(Programs::new(first, file)?),
                By::Reports(files) => Arc::new(usb_hid::Hid::new(first, files)?),
            },
        ))
    }

    fn of(&self, interface: u8) -> Result<Arc<dyn Part>, u32> {
        let claimed = lock(&self.claimed);
        let found = claimed.iter().find(|(number, _)| *number == interface);
        found.map(|(_, part)| Arc::clone(part)).ok_or(EINVAL)
    }

    /// Who takes a request to the device itself, and by which of its interfaces.
    fn any(&self) -> Result<(u8, Arc<dyn Part>), u32> {
        let mut any = lock(&self.any);
        if let Some((first, part)) = &*any {
            return Ok((*first, Arc::clone(part)));
        }
        // Windows gives a function to one who opens it at a time: the one that is open is used, if it can.
        let found = (lock(&self.claimed).iter())
            .find(|(_, part)| part.takes_all())
            .cloned();
        if let Some(found) = found {
            return Ok(found);
        }
        let (first, part) = self.open(None)?;
        *any = Some((first, Arc::clone(&part)));
        Ok((first, part))
    }
}

impl Open for Opened {
    fn claim(&self, interface: u8) -> Result<(), u32> {
        let there = {
            let any = lock(&self.any);
            let claimed = lock(&self.claimed);
            let mut open =
                (claimed.iter().map(|(_, part)| part)).chain(any.iter().map(|(_, part)| part));
            open.find(|part| part.has(interface)).cloned()
        };
        let part = match there {
            Some(part) => part,
            None => {
                let (_, part) = self.open(Some(interface))?;
                part.has(interface).then_some(part).ok_or(ENOENT)?
            }
        };
        lock(&self.claimed).push((interface, part));
        Ok(())
    }

    /// A function that nobody has any more is another program's to open.
    fn release(&self, interface: u8) {
        if let Ok(part) = self.of(interface) {
            // Its setting is the first again, as Linux leaves it. One that has no other says so.
            let _ = part.alternate(interface, 0);
        }
        lock(&self.claimed).retain(|(number, _)| *number != interface);
    }

    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32> {
        self.of(interface)?.alternate(interface, setting)
    }

    fn clear_halt(&self, endpoint: u8) -> Result<(), u32> {
        let claimed: Vec<_> = lock(&self.claimed).clone();
        let mut error = ENOENT;
        for (interface, part) in claimed {
            match part.clear_halt(interface, endpoint) {
                Ok(()) => return Ok(()),
                Err(EINVAL) => {}
                Err(why) => error = why,
            }
        }
        Err(error)
    }

    /// Windows lets no program reset a device, or have it in another configuration.
    fn reset(&self) -> Result<(), u32> {
        Err(EOPNOTSUPP)
    }

    fn configure(&self, _: u8) -> Result<(), u32> {
        Err(EBUSY)
    }

    fn begin(
        &self,
        transfer: Transfer,
        interface: Option<u8>,
        done: Done,
    ) -> Result<Arc<dyn Begun>, u32> {
        let (interface, part) = match interface {
            Some(interface) => (interface, self.of(interface)?),
            None => self.any()?,
        };
        part.begin(transfer, interface, done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr7_a_kind_is_read_as_the_registry_has_it() {
        let found = guid_in("{a5dcbf10-6530-11d2-901f-00c04fb951ed}").unwrap();
        assert_eq!(found.data1, DEVICES.data1);
        assert_eq!(found.data4, DEVICES.data4);
        for text in [
            "",
            "{}",
            "a5dcbf10-6530-11d2-901f-00c04fb951ed",
            "{a5dcbf10}",
        ] {
            assert!(guid_in(text).is_none(), "{text}");
        }
    }

    #[test]
    fn x_fr7_packets_come_to_the_places_that_the_guest_has_for_them() {
        let packet = |at, length, status| USBD_ISO_PACKET_DESCRIPTOR {
            Offset: at,
            Length: length,
            Status: status,
        };
        let each = [packet(0, 2, 0), packet(4, 4, 0), packet(8, 0, NOT_ACCESSED)];
        let said = outcome_of(0, &[3, 2, 1], &each, true, b"ab..cdef....", vec![0; 6]);
        assert_eq!(said.bytes, b"ab\0cd\0");
        assert_eq!(said.packets, [(2, 0), (2, EOVERFLOW), (0, EXDEV)]);
        assert_eq!((said.error, said.actual), (0, 4));
        let said = outcome_of(
            ESHUTDOWN,
            &[3],
            &[packet(0, 3, 0)],
            true,
            b"abc",
            vec![0; 3],
        );
        assert_eq!((said.actual, said.packets), (0, vec![(0, ESHUTDOWN)]));
        let said = outcome_of(0, &[4, 3], &[packet(0, 0, 0); 2], false, &[], vec![1; 7]);
        assert_eq!((said.actual, said.packets), (7, vec![(4, 0), (3, 0)]));
    }

    /// Whatever this computer has: nothing of it is opened. Its hubs are asked.
    #[test]
    fn x_fr7_windows_says_which_devices_there_are_with_their_descriptors() {
        let computer = Computer::default();
        let changes = follow(|| {}).unwrap();
        let found = computer.now().unwrap();
        for device in &found {
            assert!(device.descriptors.len() >= 18, "{}", device.place);
            assert_eq!(device.descriptors[..2], [18, 1], "{}", device.place);
        }
        // The same again, without asking any device.
        assert_eq!(computer.now().unwrap(), found);
        drop(changes);
    }
}

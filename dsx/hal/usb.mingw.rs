//! Windows' devices on USB: which there are and what their descriptors say, as their hubs have it, and one
//! that is open through WinUSB (`winusb.sys`), the driver that Windows has for programs.
//!
//! Windows lets a program use a device, or one function of a device with several, when that driver has it. Of
//! all others it refuses, as their own drivers have them, and they are busy for the guest. A hub gives the
//! descriptors of what is plugged into it to any program of the user's, for which no device is opened.

use std::ffi::c_void;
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
    WinUsb_ReadPipe, WinUsb_ResetPipe, WinUsb_SetCurrentAlternateSetting, WinUsb_SetPipePolicy,
    WinUsb_WritePipe, GUID_DEVINTERFACE_USB_HUB, IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION,
    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, SHORT_PACKET_TERMINATE, USB_DESCRIPTOR_REQUEST,
    USB_NODE_CONNECTION_INFORMATION_EX, WINUSB_INTERFACE_HANDLE, WINUSB_SETUP_PACKET,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
    ERROR_GEN_FAILURE, ERROR_INVALID_PARAMETER, ERROR_IO_PENDING, ERROR_NO_SUCH_DEVICE,
    ERROR_OPERATION_ABORTED, ERROR_SEM_TIMEOUT, ERROR_SHARING_VIOLATION, ERROR_SUCCESS,
};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, KEY_READ, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, StartThreadpoolIo,
    PTP_CALLBACK_INSTANCE, PTP_IO,
};
use windows_sys::Win32::System::IO::{CancelIoEx, DeviceIoControl, OVERLAPPED};

use super::{
    Begun, Device, Done, Open, Outcome, Text, Transfer, What, EBUSY, EINVAL, EIO, ENODEV, ENOENT,
    EOPNOTSUPP, EPIPE, EPROTO, ESHUTDOWN, IN, MOST,
};
use crate::plugged::host::{
    above, below, device_of, number, paths, said, wide, Changes, DEVICE, DRIVER, NAME,
};
use crate::plugged::Host;
use crate::serial::{adapter_in, interface_in};

/// Every device on USB (`GUID_DEVINTERFACE_USB_DEVICE`), which has a path of this kind beside that of its driver's.
const DEVICES: GUID = GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed);
/// The driver for programs, and the one that has a device whose functions have drivers of their own.
const FOR_PROGRAMS: &str = "WinUSB";

/// The kernel's number for a time that is over.
const ETIMEDOUT: u32 = 110;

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

/// Opens the function of the device `place` that has `interface`, or any that can be opened for a request to the device
/// itself. With it comes the number of its first interface. One that another driver has is refused.
pub fn function(place: &str, interface: Option<u8>) -> io::Result<(u8, File)> {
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
        if !said(part, &DRIVER).is_some_and(|driver| driver.eq_ignore_ascii_case(FOR_PROGRAMS)) {
            continue;
        }
        let name = said(part, &DEVICE).unwrap_or_default();
        for kind in kinds_of(part).into_iter().chain([DEVICES]) {
            for path in paths(&kind, Some(&name))? {
                match opened(&path) {
                    Ok(file) => return Ok((first, file)),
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

/// A function of the device, by the driver for programs.
struct Function {
    first: u8,
    /// Each interface's, the first one's first.
    interfaces: Mutex<Vec<(u8, usize)>>,
    /// Tells of the end of each transfer, on a thread of Windows' own.
    io: PTP_IO,
    file: File,
}

// SAFETY: WinUSB's handles and the pool's are for any thread.
unsafe impl Send for Function {}
// SAFETY: as above.
unsafe impl Sync for Function {}

impl Function {
    fn new(first: u8, file: File) -> Result<Function, u32> {
        let mut handle: WINUSB_INTERFACE_HANDLE = null_mut();
        // SAFETY: an open file, which stays as long as what is made of it.
        checked(unsafe { WinUsb_Initialize(file.as_raw_handle(), &mut handle) })?;
        // SAFETY: as above; the callback is this file's own.
        let io =
            unsafe { CreateThreadpoolIo(file.as_raw_handle(), Some(ended), null_mut(), null()) };
        if io == 0 {
            let why = error_of(&io::Error::last_os_error());
            // SAFETY: made above, and nobody has it.
            unsafe { WinUsb_Free(handle) };
            return Err(why);
        }
        Ok(Function {
            first,
            interfaces: Mutex::new(vec![(first, handle as usize)]),
            io,
            file,
        })
    }

    fn handle(&self, interface: Option<u8>) -> Result<WINUSB_INTERFACE_HANDLE, u32> {
        let mut interfaces = lock(&self.interfaces);
        let wanted = interface.unwrap_or(self.first);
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
}

impl Drop for Function {
    fn drop(&mut self) {
        // SAFETY: each transfer holds the function until its end was told, so none is on its way. This may be
        // within the last one's end, for which the pool waits before it lets go of what is its own.
        unsafe {
            CloseThreadpoolIo(self.io);
            // The first one's handle last: the others are of it.
            for (_, handle) in lock(&self.interfaces).drain(..).rev() {
                WinUsb_Free(handle as _);
            }
        }
    }
}

/// A transfer that Windows has, until [`ended`].
#[repr(C)]
struct Operation {
    /// First, as Windows gives it back by this.
    overlapped: OVERLAPPED,
    bytes: Vec<u8>,
    done: Option<Done>,
    begun: Arc<Going>,
}

/// Where it is, for who takes it back.
struct Going {
    /// 0 once it is over.
    at: Mutex<usize>,
    function: Arc<Function>,
}

impl Begun for Going {
    fn cancel(&self) {
        let at = lock(&self.at);
        if *at != 0 {
            // SAFETY: it is not over while the lock is held, so what Windows was given is there.
            unsafe { CancelIoEx(self.function.file.as_raw_handle(), *at as *const OVERLAPPED) };
        }
    }
}

unsafe extern "system" fn ended(
    _: PTP_CALLBACK_INSTANCE,
    _: *mut c_void,
    overlapped: *mut c_void,
    error: u32,
    count: usize,
    _: PTP_IO,
) {
    // SAFETY: what `begin` gave Windows, which Windows is done with and gives back once.
    let mut operation = unsafe { Box::from_raw(overlapped.cast::<Operation>()) };
    *lock(&operation.begun.at) = 0;
    let outcome = Outcome {
        error: numbered(error),
        actual: count as u32,
        packets: Vec::new(),
        bytes: std::mem::take(&mut operation.bytes),
    };
    if let Some(done) = operation.done.take() {
        done(outcome);
    }
}

/// Opens the function with an interface, or any, and says the number of its first interface.
type Functions = Box<dyn Fn(Option<u8>) -> Result<(u8, File), u32> + Send + Sync>;

/// A device whose functions are opened as the guest comes to use them.
pub struct Opened {
    functions: Functions,
    open: Mutex<Vec<Arc<Function>>>,
    /// Which function each interface that is claimed is of.
    claimed: Mutex<Vec<(u8, Arc<Function>)>>,
}

impl Opened {
    pub fn new(
        functions: impl Fn(Option<u8>) -> Result<(u8, File), u32> + Send + Sync + 'static,
    ) -> Opened {
        Opened {
            functions: Box::new(functions),
            open: Mutex::default(),
            claimed: Mutex::default(),
        }
    }

    fn of(&self, interface: u8) -> Result<Arc<Function>, u32> {
        let claimed = lock(&self.claimed);
        let found = claimed.iter().find(|(number, _)| *number == interface);
        found
            .map(|(_, function)| Arc::clone(function))
            .ok_or(EINVAL)
    }

    /// The function with `interface`, which is opened if it is not.
    fn opens(&self, interface: Option<u8>) -> Result<Arc<Function>, u32> {
        let mut open = lock(&self.open);
        let Some(wanted) = interface else {
            if let Some(any) = open.first() {
                return Ok(Arc::clone(any));
            }
            let (first, file) = (self.functions)(None)?;
            let made = Arc::new(Function::new(first, file)?);
            open.push(Arc::clone(&made));
            return Ok(made);
        };
        // One that has it says so; the last that begins before it is asked, as its own may be fewer.
        let before = open.iter().filter(|one| one.first <= wanted);
        if let Some(one) = before.max_by_key(|one| one.first) {
            if one.handle(Some(wanted)).is_ok() {
                return Ok(Arc::clone(one));
            }
        }
        let (first, file) = (self.functions)(Some(wanted))?;
        let made = Arc::new(Function::new(first, file)?);
        made.handle(Some(wanted))?;
        open.push(Arc::clone(&made));
        Ok(made)
    }
}

impl Open for Opened {
    fn claim(&self, interface: u8) -> Result<(), u32> {
        let function = self.opens(Some(interface))?;
        lock(&self.claimed).push((interface, function));
        Ok(())
    }

    fn release(&self, interface: u8) {
        // Its setting is the first again, as Linux leaves it.
        if let Ok(handle) = self.of(interface).and_then(|it| it.handle(Some(interface))) {
            // SAFETY: a handle that is open. One that has no other setting says so.
            unsafe { WinUsb_SetCurrentAlternateSetting(handle, 0) };
        }
        let mut claimed = lock(&self.claimed);
        claimed.retain(|(number, _)| *number != interface);
        // A function that nobody has any more is another program's to open.
        lock(&self.open).retain(|one| claimed.iter().any(|(_, it)| Arc::ptr_eq(it, one)));
    }

    fn alternate(&self, interface: u8, setting: u8) -> Result<(), u32> {
        let handle = self.of(interface)?.handle(Some(interface))?;
        // SAFETY: a handle that is open.
        checked(unsafe { WinUsb_SetCurrentAlternateSetting(handle, setting) })
    }

    fn clear_halt(&self, endpoint: u8) -> Result<(), u32> {
        let claimed: Vec<_> = lock(&self.claimed).clone();
        let mut error = ENOENT;
        for (interface, function) in claimed {
            let handle = function.handle(Some(interface))?;
            // SAFETY: as above. An interface without the endpoint refuses.
            match checked(unsafe { WinUsb_ResetPipe(handle, endpoint) }) {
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
        let function = match interface {
            Some(interface) => self.of(interface)?,
            None => self.opens(None)?,
        };
        let handle = function.handle(interface)?;
        if let What::Stream {
            endpoint,
            ends_short,
        } = transfer.what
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
        if matches!(transfer.what, What::Packets { .. }) {
            return Err(EOPNOTSUPP);
        }
        let begun = Arc::new(Going {
            at: Mutex::new(0),
            function: Arc::clone(&function),
        });
        let operation = Box::into_raw(Box::new(Operation {
            overlapped: OVERLAPPED::default(),
            bytes: transfer.bytes,
            done: Some(done),
            begun: Arc::clone(&begun),
        }));
        // Nobody finds it before it began, and its end waits for this lock.
        let mut at = lock(&begun.at);
        // SAFETY: made above. Windows has it from the call on, until `ended`; of what it holds only the
        // overlapped part and the bytes' room are Windows' meanwhile.
        let (done, error) = unsafe {
            let (room, length) = {
                let bytes = &mut (*operation).bytes;
                (bytes.as_mut_ptr(), bytes.len() as u32)
            };
            let overlapped = (&raw const (*operation).overlapped).cast();
            StartThreadpoolIo(function.io);
            let done = match transfer.what {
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
            };
            (done, io::Error::last_os_error())
        };
        if done == 0 && error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            // SAFETY: Windows did not take it, and no end is told of it.
            unsafe {
                CancelThreadpoolIo(function.io);
                drop(at);
                drop(Box::from_raw(operation));
            }
            return Err(error_of(&error));
        }
        *at = operation as usize;
        drop(at);
        Ok(begun)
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

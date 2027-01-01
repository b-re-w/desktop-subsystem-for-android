//! What Windows says of the devices that are plugged in: which there are of a kind, how they are below each other,
//! and when one comes or goes.

use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Child, CM_Get_DevNode_PropertyW, CM_Get_Device_Interface_ListW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_PropertyW, CM_Get_Parent,
    CM_Get_Sibling, CM_Locate_DevNodeW, CM_Register_Notification, CM_Unregister_Notification,
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CM_NOTIFY_ACTION,
    CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_0,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CR_BUFFER_SMALL, CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Foundation::DEVPROPKEY;

/// The name of the device that an interface is of (`DEVPKEY_Device_InstanceId`).
pub(crate) const DEVICE: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x78c34fc8_104a_4aca_9ea4_524d52996e57),
    pid: 256,
};
/// The driver a device has (`DEVPKEY_Device_Service`).
pub(crate) const DRIVER: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 6,
};
/// What the user reads of a device in Windows' lists (`DEVPKEY_Device_FriendlyName`).
pub(crate) const LABEL: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};
/// What a device on USB calls itself (`DEVPKEY_Device_BusReportedDeviceDesc`).
pub(crate) const NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2),
    pid: 4,
};
/// The most characters of a name that is read here.
const LONGEST: usize = 512;

pub(crate) fn failed(what: &str, error: u32) -> io::Error {
    io::Error::other(format!("{what}: Configuration Manager error {error:#x}"))
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The text in `buffer`, up to its end.
pub(crate) fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&letter| letter == 0);
    String::from_utf16_lossy(&buffer[..end.unwrap_or(buffer.len())])
}

/// The paths of all the devices of this kind that are there, or of the one called `device` alone.
pub(crate) fn paths(kind: &GUID, device: Option<&str>) -> io::Result<Vec<String>> {
    let device = device.map(wide);
    let device = device.as_ref().map_or(null(), |name| name.as_ptr());
    loop {
        let mut length = 0;
        // SAFETY: a kind of device and a value to fill.
        let error = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut length,
                kind,
                device,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if error != CR_SUCCESS {
            return Err(failed("the length of the list", error));
        }
        let mut list = vec![0u16; length as usize];
        // SAFETY: room for as many characters as is said.
        let error = unsafe {
            CM_Get_Device_Interface_ListW(
                kind,
                device,
                list.as_mut_ptr(),
                length,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        match error {
            CR_SUCCESS => {
                let each = list.split(|&letter| letter == 0);
                return Ok(each.filter(|one| !one.is_empty()).map(text).collect());
            }
            // One more came in between.
            CR_BUFFER_SMALL => {}
            error => return Err(failed("the list", error)),
        }
    }
}

/// What `ask` writes to a buffer of so many bytes, or `None` when Windows has nothing.
fn asked(ask: impl FnOnce(*mut u8, &mut u32) -> u32) -> Option<String> {
    let mut buffer = [0u16; LONGEST];
    let mut length = size_of_val(&buffer) as u32;
    (ask(buffer.as_mut_ptr().cast(), &mut length) == CR_SUCCESS).then(|| text(&buffer))
}

/// What Windows says of the device `node`.
pub(crate) fn said(node: u32, what: &DEVPROPKEY) -> Option<String> {
    let mut kind = 0;
    // SAFETY: a device that was found, and room for as many bytes as is said.
    asked(|to, length| unsafe { CM_Get_DevNode_PropertyW(node, what, &mut kind, to, length, 0) })
}

/// The device at `path`.
pub(crate) fn device_of(path: &str) -> Option<u32> {
    let (path, mut kind) = (wide(path), 0);
    // SAFETY: a path with its end, and room for as many bytes as is said.
    let device = asked(|to, length| unsafe {
        CM_Get_Device_Interface_PropertyW(path.as_ptr(), &DEVICE, &mut kind, to, length, 0)
    })?;
    located(&device)
}

/// The device that Windows calls `name`.
pub(crate) fn located(name: &str) -> Option<u32> {
    let (name, mut node) = (wide(name), 0);
    // SAFETY: a name with its end, and a value to fill.
    let error = unsafe { CM_Locate_DevNodeW(&mut node, name.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    (error == CR_SUCCESS).then_some(node)
}

/// The device that `node` is below.
pub(crate) fn above(node: u32) -> Option<u32> {
    let mut above = 0;
    // SAFETY: a device that was found, and a value to fill.
    (unsafe { CM_Get_Parent(&mut above, node, 0) } == CR_SUCCESS).then_some(above)
}

/// The devices right below `node`.
pub(crate) fn below(node: u32) -> Vec<u32> {
    let (mut found, mut next) = (Vec::new(), 0);
    // SAFETY: as above, and so are those below.
    let mut error = unsafe { CM_Get_Child(&mut next, node, 0) };
    while error == CR_SUCCESS {
        found.push(next);
        let before = next;
        // SAFETY: as above.
        error = unsafe { CM_Get_Sibling(&mut next, before, 0) };
    }
    found
}

/// A number that Windows says of the device `node`.
pub(crate) fn number(node: u32, what: &DEVPROPKEY) -> Option<u32> {
    let (mut kind, mut value, mut length) = (0, 0u32, size_of::<u32>() as u32);
    let to = (&raw mut value).cast();
    // SAFETY: a device that was found, and room for as many bytes as is said.
    let error = unsafe { CM_Get_DevNode_PropertyW(node, what, &mut kind, to, &mut length, 0) };
    (error == CR_SUCCESS && length == 4).then_some(value)
}

type Tell = Box<dyn Fn() + Send + Sync>;

/// Says when a device of a kind comes or goes, on a thread of Windows' own, until it is dropped.
pub struct Changes {
    handle: HCMNOTIFICATION,
    /// What Windows calls with, there until it does no more.
    tell: *mut Tell,
}

// SAFETY: the handle may be given up from any thread, and what is told is `Send` and `Sync`.
unsafe impl Send for Changes {}
// SAFETY: as above; nothing is reached through a shared one.
unsafe impl Sync for Changes {}

unsafe extern "system" fn changed(
    _: HCMNOTIFICATION,
    tell: *const c_void,
    _: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    // SAFETY: what was registered with, which lasts until the registration is given up.
    let tell = unsafe { &*tell.cast::<Tell>() };
    tell();
    0
}

impl Changes {
    /// For the devices of `kind`.
    pub fn new(kind: GUID, tell: impl Fn() + Send + Sync + 'static) -> io::Result<Changes> {
        let tell: *mut Tell = Box::into_raw(Box::new(Box::new(tell)));
        let filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            u: CM_NOTIFY_FILTER_0 {
                DeviceInterface: CM_NOTIFY_FILTER_0_0 { ClassGuid: kind },
            },
            ..CM_NOTIFY_FILTER::default()
        };
        let mut handle = null_mut();
        // SAFETY: a filter of its kind, and what to call with, which stays.
        let error =
            unsafe { CM_Register_Notification(&filter, tell.cast(), Some(changed), &mut handle) };
        if error != CR_SUCCESS {
            // SAFETY: Windows did not take it.
            drop(unsafe { Box::from_raw(tell) });
            return Err(failed("following the devices", error));
        }
        Ok(Changes { handle, tell })
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        // SAFETY: registered above. It returns once no call is on its way, and none comes later.
        unsafe { CM_Unregister_Notification(self.handle) };
        // SAFETY: made in `new`, and nobody has it any more.
        drop(unsafe { Box::from_raw(self.tell) });
    }
}

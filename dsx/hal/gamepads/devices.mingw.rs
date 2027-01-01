//! Whether the user has any game controller, and Windows' word that a device came or went, without the
//! libraries that read controllers.
//!
//! Windows' own controller libraries find their devices by two device interface classes: XInput
//! (`xinput1_4.dll`) by the one of the XUSB driver, and Windows.Gaming.Input by that one and by the class of
//! every HID device. A device of neither class is no controller to them. So the word that one of either
//! class came ([`News`], the configuration manager's, whose library every program has that asks about
//! devices) is heard for every controller there is, whatever it says it is.
//!
//! Of the HID devices most are none: mice, keyboards, touch screens, the buttons of a headset. Which of them
//! Windows.Gaming.Input takes for a controller is not documented, so [`any_controller`] leaves out only what
//! is known to be something else, and asks about the rest.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_List_SizeW, CM_Register_Notification, CM_Unregister_Notification,
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
    CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_0, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CR_SUCCESS,
    HCMNOTIFICATION,
};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::UI::Input::{
    GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICEINFO,
    RID_DEVICE_INFO, RIM_TYPEHID,
};

use super::raw_input;
use crate::gamepads::PadEar;

/// The controllers on the XUSB driver, or on one that stands in for it (`xinputhid.sys`).
const XUSB: GUID = GUID::from_u128(0xec87f1e3_c13b_4100_b5f7_8b84d54260cb);
/// Every HID device.
const HID: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);

/// Windows' word that a device which may be a controller came or went, told to an ear for as long as this
/// lives.
pub struct News {
    registered: Vec<HCMNOTIFICATION>,
    ear: *mut PadEar,
}

impl News {
    /// Has every arrival and removal told as [`PadEar::arrived`] from now on. The devices there are already
    /// are not told: they are looked for after this.
    pub fn start(ear: PadEar) -> Result<News, String> {
        let mut news = News {
            registered: Vec::new(),
            ear: Box::into_raw(Box::new(ear)),
        };
        for class in [XUSB, HID] {
            let filter = CM_NOTIFY_FILTER {
                cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
                Flags: 0,
                FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
                Reserved: 0,
                u: CM_NOTIFY_FILTER_0 {
                    DeviceInterface: CM_NOTIFY_FILTER_0_0 { ClassGuid: class },
                },
            };
            let mut one: HCMNOTIFICATION = null_mut();
            // SAFETY: a filter of the size it says, a function that lives as long as the program, and the
            // ear, which is freed only once the registration has ended.
            let result = unsafe {
                CM_Register_Notification(&filter, news.ear.cast(), Some(changed), &mut one)
            };
            if result != CR_SUCCESS {
                return Err(format!(
                    "Windows does not say when a device comes (configuration manager error {result})"
                ));
            }
            news.registered.push(one);
        }
        Ok(news)
    }
}

impl Drop for News {
    fn drop(&mut self) {
        for one in self.registered.drain(..) {
            // SAFETY: a registration of this, ended once. It returns after a call under way has.
            unsafe { CM_Unregister_Notification(one) };
        }
        // SAFETY: made by Box::into_raw, and nothing calls with it any more.
        drop(unsafe { Box::from_raw(self.ear) });
    }
}

unsafe extern "system" fn changed(
    _: HCMNOTIFICATION,
    ear: *const c_void,
    _: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    // SAFETY: the ear `News` gave, which outlives the registration.
    unsafe { &*ear.cast::<PadEar>() }.arrived();
    ERROR_SUCCESS
}

/// Whether Windows has a device now that may be a controller. `true` when it does not say, so that nobody's
/// controller is missed.
pub fn any_controller() -> bool {
    any_xusb() || any_hid()
}

fn any_xusb() -> bool {
    let mut length = 0u32;
    // SAFETY: a place for the length of the list, of the devices that are there.
    let result = unsafe {
        CM_Get_Device_Interface_List_SizeW(
            &mut length,
            &XUSB,
            std::ptr::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    // An empty list is its end alone.
    result != CR_SUCCESS || length > 1
}

fn any_hid() -> bool {
    let each = size_of::<RAWINPUTDEVICELIST>() as u32;
    let mut count = 0u32;
    // SAFETY: asks only for the number of devices.
    if unsafe { GetRawInputDeviceList(null_mut(), &mut count, each) } == u32::MAX {
        return true;
    }
    // Room for some that come meanwhile.
    count += 16;
    // SAFETY: plain structures Windows fills in.
    let mut devices: Vec<RAWINPUTDEVICELIST> = vec![unsafe { std::mem::zeroed() }; count as usize];
    // SAFETY: room for `count` devices.
    let got = unsafe { GetRawInputDeviceList(devices.as_mut_ptr(), &mut count, each) };
    if got == u32::MAX {
        return true;
    }
    devices.truncate(got as usize);
    (devices.iter())
        .filter(|device| device.dwType == RIM_TYPEHID)
        .any(|device| match usage(device.hDevice).map(kind) {
            None | Some(Kind::Controller) => true,
            Some(Kind::Other) => false,
            Some(Kind::Unknown) => raw_input::has_controls(device.hDevice),
        })
}

/// What a HID device says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Controller,
    Other,
    /// A maker's own kind, or one not named here: what it reports decides.
    Unknown,
}

/// What the usage page and the usage of a HID device's collection say it is, by the HID Usage Tables.
pub fn kind((page, usage): (u16, u16)) -> Kind {
    match (page, usage) {
        // Generic Desktop: pointer, mouse, keyboard, keypad; radio and display controls; system controls.
        (0x01, 0x01 | 0x02 | 0x06 | 0x07 | 0x0C..=0x0F | 0x80..=0xB7) => Kind::Other,
        // The rest of it (joystick, game pad, multi-axis controller), and the pages of simulation, virtual
        // reality, sport and game controls.
        (0x01..=0x05, _) => Kind::Controller,
        // Telephony, consumer controls, digitizers and haptics; displays; sensors; medical instruments;
        // lighting; monitors; power devices and batteries; scanners and scales; security keys.
        (0x0B..=0x0E | 0x14 | 0x20 | 0x40 | 0x59 | 0x80..=0x85 | 0x8C..=0x8E | 0xF1D0, _) => {
            Kind::Other
        }
        _ => Kind::Unknown,
    }
}

/// The usage page and usage of a HID device.
fn usage(handle: HANDLE) -> Option<(u16, u16)> {
    // SAFETY: a plain structure Windows fills in, which it takes only with its size set.
    let mut info: RID_DEVICE_INFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<RID_DEVICE_INFO>() as u32;
    let mut size = info.cbSize;
    // SAFETY: the buffer is the structure, of the size given.
    let got = unsafe {
        GetRawInputDeviceInfoW(
            handle,
            RIDI_DEVICEINFO,
            std::ptr::addr_of_mut!(info).cast(),
            &mut size,
        )
    };
    if got == u32::MAX || got == 0 {
        return None;
    }
    // SAFETY: a HID device's, whose part of the union this is.
    let hid = unsafe { info.Anonymous.hid };
    Some((hid.usUsagePage, hid.usUsage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr44_only_what_is_known_to_be_something_else_is_no_controller() {
        // A joystick, a game pad, a multi-axis controller, a flight and a racing simulation, a flipper.
        for controller in [(1, 4), (1, 5), (1, 8), (2, 1), (2, 2), (5, 2)] {
            assert_eq!(kind(controller), Kind::Controller, "{controller:?}");
        }
        // A mouse, a keyboard, the radio switch, media keys, a touch screen, a touchpad, a sensor, a battery.
        for other in [
            (1, 2),
            (1, 6),
            (1, 13),
            (12, 1),
            (13, 4),
            (13, 5),
            (0x20, 1),
            (0x84, 4),
        ] {
            assert_eq!(kind(other), Kind::Other, "{other:?}");
        }
        // A maker's own page may be anything.
        assert_eq!(kind((0xFF00, 1)), Kind::Unknown);
        assert_eq!(kind((0x92, 1)), Kind::Unknown);
    }

    #[test]
    fn fr44_windows_takes_the_registration_and_answers_for_its_devices() {
        let (ear, _heard) = crate::gamepads::pad_ear();
        let news = News::start(ear).expect("Windows says when a device comes");
        assert_eq!(news.registered.len(), 2);
        drop(news);
        // Whichever devices this computer has.
        let _ = any_controller();
    }
}

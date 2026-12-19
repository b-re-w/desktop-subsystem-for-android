//! What only Windows has of a task window's UI Automation tree: the COM values a provider
//! answers with, the tree's looks, and whether a screen reader is on.

use crate::accessibility::{Node, Role};
use crate::window_names::WindowNames;
use std::mem::ManuallyDrop;
use windows::core::{Error, BSTR, HRESULT};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I4, VT_R8};
use windows::Win32::UI::Accessibility::UIA_E_ELEMENTNOTAVAILABLE;

/// The element is gone: UI Automation's UIA_E_ELEMENTNOTAVAILABLE.
pub fn not_available() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

/// No element: S_OK with a null pointer, as UI Automation expects for "nothing there".
pub fn none<T>() -> windows::core::Result<T> {
    Err(Error::empty())
}

pub fn variant_i4(value: i32) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: writing the tag and the matching member of a fresh VARIANT.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = value;
    }
    variant
}

pub fn variant_bool(value: bool) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: as above.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = VARIANT_BOOL(if value { -1 } else { 0 });
    }
    variant
}

pub fn variant_str(value: &str) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: as above; the caller owns the string with the VARIANT.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BSTR;
        inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(value));
    }
    variant
}

pub fn variant_r8(value: f64) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: as above.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_R8;
        inner.Anonymous.dblVal = value;
    }
    variant
}

pub fn variant_empty() -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: as above.
    unsafe {
        (*variant.Anonymous.Anonymous).vt = VT_EMPTY;
    }
    variant
}

/// A new SAFEARRAY of 4-byte integers holding `values`.
pub fn safe_array(values: &[i32]) -> windows::core::Result<*mut SAFEARRAY> {
    // SAFETY: a new vector of 4-byte integers, each element written once.
    unsafe {
        let array = SafeArrayCreateVector(VT_I4, 0, values.len() as u32);
        if array.is_null() {
            return Err(Error::from_hresult(HRESULT(0x8007000Eu32 as i32)));
        }
        for (index, value) in values.iter().enumerate() {
            let index = index as i32;
            SafeArrayPutElement(
                array,
                &index,
                value as *const i32 as *const core::ffi::c_void,
            )?;
        }
        Ok(array)
    }
}

/// What a window's UI Automation tree says of the guest it shows: the role the guest gives a
/// node, the UI framework its nodes belong to, and the names of the window code.
#[derive(Clone, Copy)]
pub struct TreeLooks {
    /// The role of a node, from its class as the guest names it.
    pub role: fn(&Node) -> Role,
    /// The framework UI Automation names for every node (`UIA_FrameworkIdPropertyId`).
    pub framework: &'static str,
    /// What a task window's tree says provides it (`UIA_ProviderDescriptionPropertyId`).
    pub description: &'static str,
    /// The activity a toast is raised as (`UiaRaiseNotificationEvent`).
    pub toast_activity: &'static str,
    /// The activity any other announcement is raised as.
    pub announcement_activity: &'static str,
    /// The names of the window code, for its threads.
    pub names: &'static WindowNames,
}

impl std::fmt::Debug for TreeLooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TreeLooks")
            .field("framework", &self.framework)
            .finish_non_exhaustive()
    }
}

/// Whether Windows says a screen reader is on (`SPI_GETSCREENREADER`, which Narrator, NVDA and
/// JAWS set).
pub fn screen_reader_on() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETSCREENREADER};
    let mut on: i32 = 0;
    // SAFETY: SPI_GETSCREENREADER writes one BOOL to the pointer it is given.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETSCREENREADER,
            0,
            &mut on as *mut i32 as *mut core::ffi::c_void,
            0,
        )
    };
    read != 0 && on != 0
}

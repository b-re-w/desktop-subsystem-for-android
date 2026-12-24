//! Shortcut files (`.lnk`), through the shell's own `ShellLink` object.
//!
//! A shortcut in the Start menu carries the AppUserModelID of the windows its program opens, so
//! the taskbar groups those windows on one button, and pinning that button pins the shortcut.
//! COM must be initialised on the calling thread (`dsx_base::com_apartment::ComApartment`).

use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};

use windows::core::{Interface, GUID, HSTRING, PWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

/// `System.AppUserModel.ID`.
const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

/// What a shortcut holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    /// The program it runs.
    pub target: PathBuf,
    pub arguments: String,
    /// The file the icon comes from and the icon's index in it.
    pub icon: (PathBuf, i32),
    /// The folder the program starts in.
    pub working_dir: PathBuf,
    /// The tooltip the Start menu shows.
    pub description: String,
    /// `System.AppUserModel.ID`.
    pub app_user_model_id: String,
}

/// The longest text a shortcut field is read back with.
const MAX_TEXT: usize = 1024;

fn link() -> Result<IShellLinkW, String> {
    // SAFETY: a COM object created on a thread with COM initialised.
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("the shell cannot make shortcuts: {e}"))
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// Makes the shortcut at `path`, or replaces it in one step.
pub fn write(path: &Path, shortcut: &Shortcut) -> Result<(), String> {
    let link = link()?;
    let fail = |what: &str, e: windows::core::Error| format!("setting the {what}: {e}");
    // SAFETY: calls on a live COM object with NUL-terminated strings that outlive them.
    unsafe {
        link.SetPath(&HSTRING::from(shortcut.target.as_os_str()))
            .map_err(|e| fail("program", e))?;
        link.SetArguments(&HSTRING::from(shortcut.arguments.as_str()))
            .map_err(|e| fail("arguments", e))?;
        link.SetIconLocation(&HSTRING::from(shortcut.icon.0.as_os_str()), shortcut.icon.1)
            .map_err(|e| fail("icon", e))?;
        link.SetWorkingDirectory(&HSTRING::from(shortcut.working_dir.as_os_str()))
            .map_err(|e| fail("folder", e))?;
        link.SetDescription(&HSTRING::from(shortcut.description.as_str()))
            .map_err(|e| fail("description", e))?;
        let store: IPropertyStore = link.cast().map_err(|e| fail("properties", e))?;
        // The shell reads the ID as a plain wide string. The value borrows `id`, which
        // outlives it, and the store keeps a copy, so it is never cleared or dropped: that
        // would free memory COM did not allocate.
        let id: Vec<u16> = shortcut
            .app_user_model_id
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let value = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_LPWSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        pwszVal: PWSTR(id.as_ptr() as *mut u16),
                    },
                }),
            },
        });
        store
            .SetValue(&APP_USER_MODEL_ID, &*value)
            .map_err(|e| fail("app ID", e))?;
        store.Commit().map_err(|e| fail("app ID", e))?;
        let file: IPersistFile = link.cast().map_err(|e| fail("file", e))?;
        // Written beside the shortcut first, so a half-written one never shows.
        let mut fresh = path.as_os_str().to_owned();
        fresh.push(".new");
        let fresh = PathBuf::from(fresh);
        file.Save(&HSTRING::from(fresh.as_os_str()), true)
            .map_err(|e| format!("saving {}: {e}", fresh.display()))?;
        std::fs::rename(&fresh, path).map_err(|e| {
            let _ = std::fs::remove_file(&fresh);
            format!("putting {} in place: {e}", path.display())
        })
    }
}

/// What the shortcut at `path` holds; an error when there is none or it cannot be read.
pub fn read(path: &Path) -> Result<Shortcut, String> {
    if !path.exists() {
        return Err(format!("{} does not exist", path.display()));
    }
    let link = link()?;
    let fail = |what: &str, e: windows::core::Error| format!("reading the {what}: {e}");
    // SAFETY: calls on a live COM object, writing into buffers they are given the size of.
    unsafe {
        let file: IPersistFile = link.cast().map_err(|e| fail("file", e))?;
        file.Load(&HSTRING::from(path.as_os_str()), STGM_READ)
            .map_err(|e| fail("file", e))?;
        let mut buffer = vec![0u16; MAX_TEXT];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)
            .map_err(|e| fail("program", e))?;
        let target = PathBuf::from(text(&buffer));
        buffer.fill(0);
        link.GetArguments(&mut buffer)
            .map_err(|e| fail("arguments", e))?;
        let arguments = text(&buffer);
        buffer.fill(0);
        let mut index = 0;
        link.GetIconLocation(&mut buffer, &mut index)
            .map_err(|e| fail("icon", e))?;
        let icon = (PathBuf::from(text(&buffer)), index);
        buffer.fill(0);
        link.GetWorkingDirectory(&mut buffer)
            .map_err(|e| fail("folder", e))?;
        let working_dir = PathBuf::from(text(&buffer));
        buffer.fill(0);
        link.GetDescription(&mut buffer)
            .map_err(|e| fail("description", e))?;
        let description = text(&buffer);
        let store: IPropertyStore = link.cast().map_err(|e| fail("properties", e))?;
        // Cleared once below, and never dropped as well.
        let mut value = ManuallyDrop::new(
            store
                .GetValue(&APP_USER_MODEL_ID)
                .map_err(|e| fail("app ID", e))?,
        );
        let inner = &value.Anonymous.Anonymous;
        let app_user_model_id = if inner.vt == VT_LPWSTR {
            inner.Anonymous.pwszVal.to_string().unwrap_or_default()
        } else {
            String::new()
        };
        let _ = PropVariantClear(&mut *value);
        Ok(Shortcut {
            target,
            arguments,
            icon,
            working_dir,
            description,
            app_user_model_id,
        })
    }
}

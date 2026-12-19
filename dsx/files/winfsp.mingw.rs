//! WinFsp, the file system driver that shows a program's files as a Windows file system: the part
//! of its API (`inc/winfsp/winfsp.h` and `inc/winfsp/fsctl.h` of WinFsp 2.2) that the guest file
//! view uses.
//!
//! WinFsp is installed beside DSA from its own package (the installer chains it), so its DLL is
//! loaded from where that package put it, as WinFsp's own `FspLoad` does: by name first, then
//! from the folder the package records in the registry. Nothing is linked at build time, so DSA
//! starts and runs without WinFsp, and only the file view is missing then.
//!
//! WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos.
//! <https://github.com/winfsp/winfsp>

use std::ffi::c_void;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_NOTIFY, REG_NOTIFY_CHANGE_NAME, REG_NOTIFY_THREAD_AGNOSTIC, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, RegisterWaitForSingleObject, UnregisterWaitEx, INFINITE, WT_EXECUTEDEFAULT,
};

pub type NtStatus = i32;
pub type Boolean = u8;
pub type Pwstr = *mut u16;

/// The control device of a file system reached by a network path (`\\server\share`).
pub const NET_DEVICE_NAME: &str = "WinFsp.Net";

/// `FSP_FSCTL_VOLUME_PREFIX_SIZE` and `FSP_FSCTL_VOLUME_FSNAME_SIZE`, in characters.
pub const PREFIX_CHARS: usize = 192;
pub const FSNAME_CHARS: usize = 16;

/// The bits of `FSP_FSCTL_VOLUME_PARAMS`' first flags word, in the header's order.
pub mod volume_flag {
    pub const CASE_SENSITIVE_SEARCH: u32 = 1 << 0;
    pub const CASE_PRESERVED_NAMES: u32 = 1 << 1;
    pub const UNICODE_ON_DISK: u32 = 1 << 2;
    pub const PERSISTENT_ACLS: u32 = 1 << 3;
    pub const REPARSE_POINTS: u32 = 1 << 4;
    pub const REPARSE_POINTS_ACCESS_CHECK: u32 = 1 << 5;
    pub const NAMED_STREAMS: u32 = 1 << 6;
    pub const HARD_LINKS: u32 = 1 << 7;
    pub const EXTENDED_ATTRIBUTES: u32 = 1 << 8;
    pub const READ_ONLY_VOLUME: u32 = 1 << 9;
    pub const POST_CLEANUP_WHEN_MODIFIED_ONLY: u32 = 1 << 10;
    pub const PASS_QUERY_DIRECTORY_PATTERN: u32 = 1 << 11;
    pub const ALWAYS_USE_DOUBLE_BUFFERING: u32 = 1 << 12;
    pub const PASS_QUERY_DIRECTORY_FILE_NAME: u32 = 1 << 13;
    pub const FLUSH_AND_PURGE_ON_CLEANUP: u32 = 1 << 14;
    pub const DEVICE_CONTROL: u32 = 1 << 15;
    pub const UM_FILE_CONTEXT_IS_USER_CONTEXT2: u32 = 1 << 16;
    pub const UM_FILE_CONTEXT_IS_FULL_CONTEXT: u32 = 1 << 17;
    pub const UM_NO_REPARSE_POINTS_DIR_CHECK: u32 = 1 << 18;
    pub const ALLOW_OPEN_IN_KERNEL_MODE: u32 = 1 << 24;
    pub const CASE_PRESERVED_EXTENDED_ATTRIBUTES: u32 = 1 << 25;
    pub const WSL_FEATURES: u32 = 1 << 26;
    pub const DIRECTORY_MARKER_AS_NEXT_OFFSET: u32 = 1 << 27;
    pub const SUPPORTS_POSIX_UNLINK_RENAME: u32 = 1 << 29;
    pub const POST_DISPOSITION_WHEN_NECESSARY_ONLY: u32 = 1 << 30;
}

/// `FSP_FSCTL_VOLUME_PARAMS`, version 1.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VolumeParams {
    pub version: u16,
    pub sector_size: u16,
    pub sectors_per_allocation_unit: u16,
    pub max_component_length: u16,
    pub volume_creation_time: u64,
    pub volume_serial_number: u32,
    pub transact_timeout: u32,
    pub irp_timeout: u32,
    pub irp_capacity: u32,
    pub file_info_timeout: u32,
    /// [`volume_flag`].
    pub flags: u32,
    pub prefix: [u16; PREFIX_CHARS],
    pub file_system_name: [u16; FSNAME_CHARS],
    /// Which of the timeouts below are given.
    pub timeouts_valid: u32,
    pub volume_info_timeout: u32,
    pub dir_info_timeout: u32,
    pub security_timeout: u32,
    pub stream_info_timeout: u32,
    pub ea_timeout: u32,
    pub fsext_control_code: u32,
    pub reserved32: [u32; 1],
    pub reserved64: [u64; 2],
}

/// `FSP_FSCTL_VOLUME_INFO`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VolumeInfo {
    pub total_size: u64,
    pub free_size: u64,
    pub volume_label_length: u16,
    pub volume_label: [u16; 32],
}

/// `FSP_FSCTL_FILE_INFO`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub file_attributes: u32,
    pub reparse_tag: u32,
    pub allocation_size: u64,
    pub file_size: u64,
    pub creation_time: u64,
    pub last_access_time: u64,
    pub last_write_time: u64,
    pub change_time: u64,
    pub index_number: u64,
    pub hard_links: u32,
    pub ea_size: u32,
}

/// `FSP_FSCTL_DIR_INFO`, without the name that follows it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DirInfo {
    /// The size of this and of the name after it, in bytes.
    pub size: u16,
    pub file_info: FileInfo,
    /// The union of `NextOffset` and the padding that makes it as big as
    /// `FILE_ID_BOTH_DIR_INFORMATION`.
    pub padding: [u8; 24],
}

/// The start of `FSP_FILE_SYSTEM`: the rest is WinFsp's own.
#[repr(C)]
pub struct FileSystem {
    pub version: u16,
    /// The file system's own pointer, which WinFsp leaves alone.
    pub user_context: *mut c_void,
}

type Fs = *mut FileSystem;
type Context = *mut c_void;
type Psd = *mut c_void;

/// `FSP_FILE_SYSTEM_INTERFACE`: the file system's operations, as WinFsp calls them. A `None`
/// is an operation the file system does not have.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Interface {
    pub get_volume_info: Option<unsafe extern "system" fn(Fs, *mut VolumeInfo) -> NtStatus>,
    pub set_volume_label: Option<unsafe extern "system" fn(Fs, Pwstr, *mut VolumeInfo) -> NtStatus>,
    pub get_security_by_name:
        Option<unsafe extern "system" fn(Fs, Pwstr, *mut u32, Psd, *mut usize) -> NtStatus>,
    #[allow(clippy::type_complexity)]
    pub create: Option<
        unsafe extern "system" fn(
            Fs,
            Pwstr,
            u32,
            u32,
            u32,
            Psd,
            u64,
            *mut Context,
            *mut FileInfo,
        ) -> NtStatus,
    >,
    pub open: Option<
        unsafe extern "system" fn(Fs, Pwstr, u32, u32, *mut Context, *mut FileInfo) -> NtStatus,
    >,
    pub overwrite: Option<
        unsafe extern "system" fn(Fs, Context, u32, Boolean, u64, *mut FileInfo) -> NtStatus,
    >,
    pub cleanup: Option<unsafe extern "system" fn(Fs, Context, Pwstr, u32)>,
    pub close: Option<unsafe extern "system" fn(Fs, Context)>,
    pub read:
        Option<unsafe extern "system" fn(Fs, Context, *mut c_void, u64, u32, *mut u32) -> NtStatus>,
    #[allow(clippy::type_complexity)]
    pub write: Option<
        unsafe extern "system" fn(
            Fs,
            Context,
            *mut c_void,
            u64,
            u32,
            Boolean,
            Boolean,
            *mut u32,
            *mut FileInfo,
        ) -> NtStatus,
    >,
    pub flush: Option<unsafe extern "system" fn(Fs, Context, *mut FileInfo) -> NtStatus>,
    pub get_file_info: Option<unsafe extern "system" fn(Fs, Context, *mut FileInfo) -> NtStatus>,
    pub set_basic_info: Option<
        unsafe extern "system" fn(Fs, Context, u32, u64, u64, u64, u64, *mut FileInfo) -> NtStatus,
    >,
    pub set_file_size:
        Option<unsafe extern "system" fn(Fs, Context, u64, Boolean, *mut FileInfo) -> NtStatus>,
    pub can_delete: Option<unsafe extern "system" fn(Fs, Context, Pwstr) -> NtStatus>,
    pub rename: Option<unsafe extern "system" fn(Fs, Context, Pwstr, Pwstr, Boolean) -> NtStatus>,
    pub get_security: Option<unsafe extern "system" fn(Fs, Context, Psd, *mut usize) -> NtStatus>,
    pub set_security: Option<unsafe extern "system" fn(Fs, Context, u32, Psd) -> NtStatus>,
    pub read_directory: Option<
        unsafe extern "system" fn(
            Fs,
            Context,
            Pwstr,
            Pwstr,
            *mut c_void,
            u32,
            *mut u32,
        ) -> NtStatus,
    >,
    /// The operations after `ReadDirectory` (reparse points, streams, `GetDirInfoByName`,
    /// `Control`, `SetDelete`, `CreateEx`, `OverwriteEx`, extended attributes,
    /// `DispatcherStopped`) and the header's reserved slots: none of them are used.
    pub unused: [Option<unsafe extern "system" fn()>; 45],
}

impl Default for Interface {
    fn default() -> Interface {
        Interface {
            get_volume_info: None,
            set_volume_label: None,
            get_security_by_name: None,
            create: None,
            open: None,
            overwrite: None,
            cleanup: None,
            close: None,
            read: None,
            write: None,
            flush: None,
            get_file_info: None,
            set_basic_info: None,
            set_file_size: None,
            can_delete: None,
            rename: None,
            get_security: None,
            set_security: None,
            read_directory: None,
            unused: [None; 45],
        }
    }
}

/// `FspCleanupDelete`: the cleanup that ends a file marked for deletion.
pub const CLEANUP_DELETE: u32 = 0x01;

/// `FILE_DIRECTORY_FILE`, among `Create`'s options.
pub const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;

/// The functions of WinFsp's DLL the file view calls.
pub struct Api {
    _module: Module,
    pub create: unsafe extern "system" fn(
        Pwstr,
        *const VolumeParams,
        *const Interface,
        *mut Fs,
    ) -> NtStatus,
    pub delete: unsafe extern "system" fn(Fs),
    pub start_dispatcher: unsafe extern "system" fn(Fs, u32) -> NtStatus,
    pub stop_dispatcher: unsafe extern "system" fn(Fs),
    pub add_dir_info:
        unsafe extern "system" fn(*mut DirInfo, *mut c_void, u32, *mut u32) -> Boolean,
    /// The process that asked for the operation running on this thread, for the operations
    /// that open a file and for a rename; 0 for the others.
    pub operation_process_id: unsafe extern "system" fn() -> u32,
}

struct Module(HMODULE);

// The module handle is only passed back to the loader.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: the handle came from LoadLibraryW and nothing uses it after this.
        unsafe { FreeLibrary(self.0) };
    }
}

/// WinFsp's DLL for this processor.
const DLL: &str = if cfg!(target_arch = "aarch64") {
    "winfsp-a64.dll"
} else {
    "winfsp-x64.dll"
};

/// Where WinFsp's package records its folder. Its package is a 32-bit one, so on every 64-bit
/// Windows the key is in the 32-bit view.
const INSTALL_KEY: &str = r"Software\WOW6432Node\WinFsp";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// WinFsp's API, loaded the first time it can be and kept from then on; `Err` says why it cannot
/// be yet (WinFsp is not installed), and the next call tries again.
pub fn api() -> Result<&'static Api, String> {
    static API: Mutex<Option<&'static Api>> = Mutex::new(None);
    let mut loaded = API.lock().unwrap_or_else(|held| held.into_inner());
    if let Some(api) = *loaded {
        return Ok(api);
    }
    let api: &'static Api = Box::leak(Box::new(load()?));
    *loaded = Some(api);
    Ok(api)
}

/// Whether WinFsp's package is installed: it records its folder when it is.
pub fn installed() -> bool {
    install_dir().is_some()
}

/// The key WinFsp's own key is made in.
const PARENT_KEY: &str = r"Software\WOW6432Node";

/// Calls `then` whenever the names under the key WinFsp's package records its folder in change,
/// which they do when WinFsp is installed. Windows says when (`RegNotifyChangeKeyValue`), and the
/// wait for it is the thread pool's: no thread is kept and nothing is asked again on a timer. It
/// lasts until it is dropped.
pub struct InstallWatch {
    wait: HANDLE,
    watched: *mut Watched,
}

struct Watched {
    key: HKEY,
    event: HANDLE,
    then: Box<dyn Fn() + Send + Sync>,
}

// The handles are the host's, for any thread, and `then` is Send and Sync.
unsafe impl Send for InstallWatch {}
unsafe impl Sync for InstallWatch {}

impl Watched {
    /// Asks Windows to signal the event at the next change, from whichever thread asks.
    fn arm(&self) -> std::io::Result<()> {
        // SAFETY: the key and the event are open while the watch is.
        let asked = unsafe {
            RegNotifyChangeKeyValue(
                self.key,
                0,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_THREAD_AGNOSTIC,
                self.event,
                1,
            )
        };
        if asked == 0 {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(asked as i32))
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        // SAFETY: opened by `InstallWatch::start`, closed once, after the wait ended.
        unsafe {
            CloseHandle(self.event);
            RegCloseKey(self.key);
        }
    }
}

unsafe extern "system" fn changed(context: *mut c_void, _timed_out: bool) {
    // SAFETY: the watch's own, which outlives the wait.
    let watched = unsafe { &*context.cast::<Watched>() };
    // Asked again before looking, so a change while `then` runs is not missed.
    let _ = watched.arm();
    (watched.then)();
}

impl InstallWatch {
    pub fn start(then: Box<dyn Fn() + Send + Sync>) -> std::io::Result<InstallWatch> {
        let parent = wide(PARENT_KEY);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: a terminated name and a place for the key.
        let opened =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, parent.as_ptr(), 0, KEY_NOTIFY, &mut key) };
        if opened != 0 {
            return Err(std::io::Error::from_raw_os_error(opened as i32));
        }
        // SAFETY: an unnamed auto-reset event, not signalled.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            let error = std::io::Error::last_os_error();
            // SAFETY: opened above, and nobody else has it.
            unsafe { RegCloseKey(key) };
            return Err(error);
        }
        let watched = Box::new(Watched { key, event, then });
        watched.arm()?;
        let watched = Box::into_raw(watched);
        let mut wait: HANDLE = std::ptr::null_mut();
        // SAFETY: the event and the context live until Drop has ended the wait.
        let registered = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                (*watched).event,
                Some(changed),
                watched.cast::<c_void>(),
                INFINITE,
                WT_EXECUTEDEFAULT,
            )
        };
        if registered == 0 {
            let error = std::io::Error::last_os_error();
            // SAFETY: no wait has it.
            drop(unsafe { Box::from_raw(watched) });
            return Err(error);
        }
        Ok(InstallWatch { wait, watched })
    }
}

impl Drop for InstallWatch {
    fn drop(&mut self) {
        // SAFETY: waits until a callback that runs has returned, so the context is free after.
        // It must not be dropped from its own callback.
        unsafe {
            UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE);
            drop(Box::from_raw(self.watched));
        }
    }
}

fn install_dir() -> Option<String> {
    let (key, value) = (wide(INSTALL_KEY), wide("InstallDir"));
    let mut buffer = [0u16; 520];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: the buffer and its size in bytes are this function's own.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if result != 0 {
        return None;
    }
    let chars = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buffer[..chars]))
}

fn load() -> Result<Api, String> {
    let by_name = wide(DLL);
    // SAFETY: a valid, terminated name.
    let mut module = unsafe { LoadLibraryW(by_name.as_ptr()) };
    if module.is_null() {
        let folder = install_dir().ok_or_else(|| "WinFsp is not installed".to_string())?;
        let path = wide(&format!("{}\\bin\\{DLL}", folder.trim_end_matches('\\')));
        // SAFETY: as above.
        module = unsafe { LoadLibraryW(path.as_ptr()) };
        if module.is_null() {
            return Err(format!(
                "WinFsp's {DLL} cannot be loaded from {folder}: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    let module = Module(module);
    let find = |name: &str| -> Result<unsafe extern "system" fn() -> isize, String> {
        let name = format!("{name}\0");
        // SAFETY: the module is loaded and the name terminated.
        unsafe { GetProcAddress(module.0, name.as_ptr()) }
            .ok_or_else(|| format!("WinFsp's {DLL} has no {}", name.trim_end_matches('\0')))
    };
    // An export as the function type of the field it goes to.
    unsafe fn to<F: Copy>(export: unsafe extern "system" fn() -> isize) -> F {
        debug_assert_eq!(std::mem::size_of::<F>(), std::mem::size_of_val(&export));
        std::mem::transmute_copy(&export)
    }
    // SAFETY: each pointer is the export of that name, whose type is the header's.
    unsafe {
        Ok(Api {
            create: to(find("FspFileSystemCreate")?),
            delete: to(find("FspFileSystemDelete")?),
            start_dispatcher: to(find("FspFileSystemStartDispatcher")?),
            stop_dispatcher: to(find("FspFileSystemStopDispatcher")?),
            add_dir_info: to(find("FspFileSystemAddDirInfo")?),
            operation_process_id: to(find("FspFileSystemOperationProcessIdF")?),
            _module: module,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    // The sizes and places below are those of WinFsp 2.2's headers: their static assertions
    // (456, 504, 88, 72, 104, 64 operations) and the fields' places that follow from them.

    #[test]
    fn fr29_the_volume_parameters_are_laid_out_as_winfsps_header() {
        assert_eq!(size_of::<VolumeParams>(), 504);
        assert_eq!(offset_of!(VolumeParams, version), 0);
        assert_eq!(offset_of!(VolumeParams, sector_size), 2);
        assert_eq!(offset_of!(VolumeParams, sectors_per_allocation_unit), 4);
        assert_eq!(offset_of!(VolumeParams, max_component_length), 6);
        assert_eq!(offset_of!(VolumeParams, volume_creation_time), 8);
        assert_eq!(offset_of!(VolumeParams, volume_serial_number), 16);
        assert_eq!(offset_of!(VolumeParams, transact_timeout), 20);
        assert_eq!(offset_of!(VolumeParams, irp_timeout), 24);
        assert_eq!(offset_of!(VolumeParams, irp_capacity), 28);
        assert_eq!(offset_of!(VolumeParams, file_info_timeout), 32);
        assert_eq!(offset_of!(VolumeParams, flags), 36);
        assert_eq!(offset_of!(VolumeParams, prefix), 40);
        assert_eq!(offset_of!(VolumeParams, file_system_name), 40 + 384);
        // Version 0 ends here.
        assert_eq!(offset_of!(VolumeParams, timeouts_valid), 456);
        assert_eq!(offset_of!(VolumeParams, volume_info_timeout), 460);
        assert_eq!(offset_of!(VolumeParams, dir_info_timeout), 464);
        assert_eq!(offset_of!(VolumeParams, security_timeout), 468);
        assert_eq!(offset_of!(VolumeParams, stream_info_timeout), 472);
        assert_eq!(offset_of!(VolumeParams, ea_timeout), 476);
        assert_eq!(offset_of!(VolumeParams, fsext_control_code), 480);
        assert_eq!(offset_of!(VolumeParams, reserved32), 484);
        assert_eq!(offset_of!(VolumeParams, reserved64), 488);
    }

    #[test]
    fn fr29_the_volume_and_file_information_are_laid_out_as_winfsps_header() {
        assert_eq!(size_of::<VolumeInfo>(), 88);
        assert_eq!(offset_of!(VolumeInfo, free_size), 8);
        assert_eq!(offset_of!(VolumeInfo, volume_label_length), 16);
        assert_eq!(offset_of!(VolumeInfo, volume_label), 18);
        assert_eq!(size_of::<FileInfo>(), 72);
        assert_eq!(offset_of!(FileInfo, reparse_tag), 4);
        assert_eq!(offset_of!(FileInfo, allocation_size), 8);
        assert_eq!(offset_of!(FileInfo, file_size), 16);
        assert_eq!(offset_of!(FileInfo, creation_time), 24);
        assert_eq!(offset_of!(FileInfo, last_access_time), 32);
        assert_eq!(offset_of!(FileInfo, last_write_time), 40);
        assert_eq!(offset_of!(FileInfo, change_time), 48);
        assert_eq!(offset_of!(FileInfo, index_number), 56);
        assert_eq!(offset_of!(FileInfo, hard_links), 64);
        assert_eq!(offset_of!(FileInfo, ea_size), 68);
        assert_eq!(size_of::<DirInfo>(), 104);
        assert_eq!(offset_of!(DirInfo, file_info), 8);
        assert_eq!(offset_of!(DirInfo, padding), 80);
    }

    #[test]
    fn fr29_the_file_systems_own_pointer_is_where_winfsps_header_has_it() {
        assert_eq!(
            offset_of!(FileSystem, user_context),
            size_of::<*mut c_void>()
        );
    }

    #[test]
    fn fr29_the_operations_are_in_winfsps_order() {
        let slot = size_of::<Option<unsafe extern "system" fn()>>();
        assert_eq!(size_of::<Interface>(), 64 * slot);
        assert_eq!(offset_of!(Interface, get_volume_info), 0);
        assert_eq!(offset_of!(Interface, get_security_by_name), 2 * slot);
        assert_eq!(offset_of!(Interface, create), 3 * slot);
        assert_eq!(offset_of!(Interface, open), 4 * slot);
        assert_eq!(offset_of!(Interface, overwrite), 5 * slot);
        assert_eq!(offset_of!(Interface, cleanup), 6 * slot);
        assert_eq!(offset_of!(Interface, close), 7 * slot);
        assert_eq!(offset_of!(Interface, read), 8 * slot);
        assert_eq!(offset_of!(Interface, write), 9 * slot);
        assert_eq!(offset_of!(Interface, flush), 10 * slot);
        assert_eq!(offset_of!(Interface, get_file_info), 11 * slot);
        assert_eq!(offset_of!(Interface, set_basic_info), 12 * slot);
        assert_eq!(offset_of!(Interface, set_file_size), 13 * slot);
        assert_eq!(offset_of!(Interface, can_delete), 14 * slot);
        assert_eq!(offset_of!(Interface, rename), 15 * slot);
        assert_eq!(offset_of!(Interface, get_security), 16 * slot);
        assert_eq!(offset_of!(Interface, set_security), 17 * slot);
        assert_eq!(offset_of!(Interface, read_directory), 18 * slot);
    }
}

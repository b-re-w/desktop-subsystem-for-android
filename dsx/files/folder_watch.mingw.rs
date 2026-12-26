//! Folders followed through Windows' change notifications.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};

use super::Heard;

/// An event that ends the wait.
pub(super) struct Stop(Arc<OwnedHandle>);

impl Stop {
    pub(super) fn new() -> io::Result<Stop> {
        // SAFETY: an unnamed event that stays set, not set yet.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        Ok(Stop(Arc::new(unsafe {
            OwnedHandle::from_raw_handle(event.cast())
        })))
    }

    pub(super) fn stop(&self) {
        // SAFETY: an open event.
        unsafe { SetEvent(self.0.as_raw_handle().cast()) };
    }
}

/// One folder's change notification.
struct Notice(HANDLE);

// SAFETY: a handle of the process, waited on and closed on one thread at a time.
unsafe impl Send for Notice {}

impl Drop for Notice {
    fn drop(&mut self) {
        // SAFETY: opened by `watch`, and closed only here.
        unsafe { FindCloseChangeNotification(self.0) };
    }
}

pub(super) struct Waits {
    stop: Arc<OwnedHandle>,
    folders: Vec<Notice>,
}

impl Waits {
    pub(super) fn new(stop: &Stop) -> io::Result<Waits> {
        Ok(Waits {
            stop: Arc::clone(&stop.0),
            folders: Vec::new(),
        })
    }

    /// Follows `folders`, and nothing it did before.
    pub(super) fn watch(&mut self, folders: &[PathBuf]) -> io::Result<()> {
        self.folders.clear();
        for folder in folders {
            let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: a path that ends in its zero.
            let notice = unsafe {
                FindFirstChangeNotificationW(
                    path.as_ptr(),
                    0,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                )
            };
            if notice == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            self.folders.push(Notice(notice));
        }
        Ok(())
    }

    pub(super) fn wait(&mut self) -> io::Result<Heard> {
        let mut handles: Vec<HANDLE> = vec![self.stop.as_raw_handle().cast()];
        handles.extend(self.folders.iter().map(|notice| notice.0));
        // SAFETY: handles this value holds open; it sleeps until one is set.
        let which =
            unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
        if which == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        if which == WAIT_OBJECT_0 {
            return Ok(Heard::Stop);
        }
        let Some(notice) = handles.get((which - WAIT_OBJECT_0) as usize) else {
            return Err(io::Error::other("a wait that ended with no folder"));
        };
        // Asked for again before anybody reads the folder, so nothing in between is missed.
        // SAFETY: the open notification that was just set.
        let again = unsafe { FindNextChangeNotification(*notice) } != 0;
        Ok(if again { Heard::Change } else { Heard::Gone })
    }
}

//! Handing a handle to another process on Windows: a duplicate made straight into the other
//! process's handle table.

use std::io::{Error, Result};
use std::os::windows::io::AsRawHandle;
use std::process::Child;
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, HANDLE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub(crate) struct Peer {
    process: HANDLE,
}

// SAFETY: a process handle may be used from any thread.
unsafe impl Send for Peer {}
// SAFETY: as above.
unsafe impl Sync for Peer {}

/// A duplicate of this process's `handle` in the handle table of `to`, not inheritable.
fn duplicate(handle: HANDLE, to: HANDLE) -> Result<HANDLE> {
    let mut made: HANDLE = std::ptr::null_mut();
    // SAFETY: the call takes handles by value and writes the one it makes to `made`. A value
    // that is no handle of this process makes the call fail.
    let done = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle,
            to,
            &mut made,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if done == 0 {
        return Err(Error::last_os_error());
    }
    Ok(made)
}

impl Peer {
    pub(crate) fn of(child: &Child) -> Result<Self> {
        // SAFETY: the pseudo handle of this process needs no closing.
        let own = unsafe { GetCurrentProcess() };
        Ok(Self {
            process: duplicate(child.as_raw_handle().cast(), own)?,
        })
    }

    pub(crate) fn give(&self, handle: usize) -> Result<usize> {
        Ok(duplicate(handle as HANDLE, self.process)? as usize)
    }

    pub(crate) fn fetch(&self, handle: usize) -> Result<usize> {
        let mut made: HANDLE = std::ptr::null_mut();
        // SAFETY: as in `duplicate`, the other way round.
        let done = unsafe {
            DuplicateHandle(
                self.process,
                handle as HANDLE,
                GetCurrentProcess(),
                &mut made,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        Ok(made as usize)
    }

    pub(crate) fn take(&self, handle: usize) {
        // SAFETY: the call takes handles by value, and with no process to give a duplicate to
        // it makes none. The caller answers for the peer not using the handle.
        unsafe {
            DuplicateHandle(
                self.process,
                handle as HANDLE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                0,
                DUPLICATE_CLOSE_SOURCE,
            )
        };
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's own.
        unsafe { CloseHandle(self.process) };
    }
}

//! Handing a handle to another process on Windows: a duplicate made straight into the other
//! process's handle table.

use std::ffi::c_void;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, HANDLE,
};
use windows_sys::Win32::System::Memory::{
    UnmapViewOfFile2, VirtualAlloc2, VirtualAllocEx, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT,
    MEM_PRESERVE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

// The system calls that read and write another process's memory. ReadProcessMemory and
// WriteProcessMemory end in them too, but the latter first looks at and changes the pages'
// protection, which makes a 4 KiB write take about 200 µs instead of 2 µs.
#[link(name = "ntdll")]
extern "system" {
    fn NtReadVirtualMemory(
        process: HANDLE,
        address: *const c_void,
        buffer: *mut c_void,
        size: usize,
        done: *mut usize,
    ) -> i32;
    fn NtWriteVirtualMemory(
        process: HANDLE,
        address: *mut c_void,
        buffer: *const c_void,
        size: usize,
        done: *mut usize,
    ) -> i32;
}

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
    pub(crate) fn of(process: BorrowedHandle<'_>) -> Result<Self> {
        // SAFETY: the pseudo handle of this process needs no closing.
        let own = unsafe { GetCurrentProcess() };
        Ok(Self {
            process: duplicate(process.as_raw_handle().cast(), own)?,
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

/// What a call of the system that returns a status says, as a result.
fn status(status: i32, done: usize, len: usize) -> Result<()> {
    if status < 0 {
        return Err(Error::other(format!(
            "the system refused the other process's memory (status {status:#x})"
        )));
    }
    if done != len {
        return Err(Error::new(
            ErrorKind::UnexpectedEof,
            "part of the memory was not there",
        ));
    }
    Ok(())
}

impl Peer {
    pub(crate) fn reserve(&self, len: usize) -> Result<u64> {
        // SAFETY: the call makes a reservation in the peer and touches nothing of this process.
        let base = unsafe {
            VirtualAllocEx(
                self.process,
                std::ptr::null(),
                len,
                MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if base.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(base as u64)
    }

    pub(crate) fn reserve_for_views(&self, len: usize) -> Result<u64> {
        // SAFETY: as in `reserve`. The call has no parameters beside its own.
        let base = unsafe {
            VirtualAlloc2(
                self.process,
                std::ptr::null(),
                len,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        };
        if base.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(base as u64)
    }

    /// The only place that takes a view from another process. The addresses stay taken: without
    /// that a compartment of the peer's went on reaching the memory.
    pub(crate) fn take_view(&self, address: u64) -> bool {
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: address as *mut c_void,
        };
        // SAFETY: the call changes the peer alone, whose code finds a page that is not there. Where
        // no view begins it changes nothing.
        unsafe { UnmapViewOfFile2(self.process, view, MEM_PRESERVE_PLACEHOLDER) != 0 }
    }

    pub(crate) fn commit(&self, address: u64, len: usize) -> Result<()> {
        // SAFETY: as in `reserve`. Pages that are committed already keep what is in them.
        let done = unsafe {
            VirtualAllocEx(
                self.process,
                address as *const c_void,
                len,
                MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        if done.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn read(&self, address: u64, into: &mut [u8]) -> Result<()> {
        let mut done = 0;
        // SAFETY: the call writes at most `into.len()` bytes to `into`, and only reads the peer.
        let called = unsafe {
            NtReadVirtualMemory(
                self.process,
                address as *const c_void,
                into.as_mut_ptr().cast(),
                into.len(),
                &mut done,
            )
        };
        status(called, done, into.len())
    }

    pub(crate) fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        let mut done = 0;
        // SAFETY: the call reads `bytes` and writes only the peer's memory.
        let called = unsafe {
            NtWriteVirtualMemory(
                self.process,
                address as *mut c_void,
                bytes.as_ptr().cast(),
                bytes.len(),
                &mut done,
            )
        };
        status(called, done, bytes.len())
    }
}

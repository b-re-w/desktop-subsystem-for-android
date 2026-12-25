//! A parent on Windows: a start may name any process that the starter may make children of. The new
//! process then takes from it what it would take from its starter: the token, unless the start gives
//! one, the jobs, and the handles that the start names, which are looked for in the parent's own
//! table. The folder and the variables stay the starter's.

use std::io::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use crate::child::{command, Attributes, Child};
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    DuplicateHandle, RtlNtStatusToDosError, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetProcessId, OpenProcess, OpenProcessToken,
    WaitForSingleObject, DETACHED_PROCESS, EXTENDED_STARTUPINFO_PRESENT, PROCESS_BASIC_INFORMATION,
    PROCESS_CREATE_PROCESS, PROCESS_DUP_HANDLE, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
    STARTUPINFOEXW,
};

pub(crate) struct Above(OwnedHandle);

impl Above {
    pub(crate) fn open(id: u32) -> Result<Self> {
        let rights = PROCESS_CREATE_PROCESS
            | PROCESS_DUP_HANDLE
            | PROCESS_QUERY_LIMITED_INFORMATION
            | PROCESS_SYNCHRONIZE;
        // SAFETY: a plain call. The handle it makes is this function's.
        let process = unsafe { OpenProcess(rights, 0, id) };
        if process.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: as above.
        Ok(Self(unsafe {
            OwnedHandle::from_raw_handle(process.cast())
        }))
    }

    pub(crate) fn is_above(&self, id: u32) -> Result<bool> {
        // SAFETY: as above.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        if process.is_null() {
            return Err(Error::last_os_error());
        }
        let mut about = PROCESS_BASIC_INFORMATION::default();
        // SAFETY: the handle is this function's, closed once, and the answer has room for itself.
        let status = unsafe {
            let process = OwnedHandle::from_raw_handle(process.cast());
            NtQueryInformationProcess(
                process.as_raw_handle().cast(),
                ProcessBasicInformation,
                (&raw mut about).cast(),
                size_of_val(&about) as u32,
                null_mut(),
            )
        };
        if status < 0 {
            // SAFETY: a plain call.
            let error = unsafe { RtlNtStatusToDosError(status) };
            return Err(Error::from_raw_os_error(error as i32));
        }
        // The number is this one's as long as this value keeps it open. One that was given again
        // before is of a process that began after the child did.
        Ok(about.InheritedFromUniqueProcessId == self.id() as usize)
    }

    pub(crate) fn start(&self, program: &Path, arguments: &[&str]) -> Result<Child> {
        let mut token = null_mut();
        // SAFETY: this process, and an out pointer. The handle is this function's.
        let token = unsafe {
            let rights = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY;
            if OpenProcessToken(GetCurrentProcess(), rights, &mut token) == 0 {
                return Err(Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(token.cast())
        };
        let (program, mut line) = command(program, arguments);
        // The one above has no window station of the user's to take over.
        let mut desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain([0]).collect();
        let above = [self.handle()];
        let attributes = Attributes::new(&[(PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, &above)])?;
        let mut start = STARTUPINFOEXW {
            StartupInfo: dsx_base::background_process::startup_info(),
            lpAttributeList: attributes.at(),
        };
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        start.StartupInfo.lpDesktop = desktop.as_mut_ptr();
        let mut made = PROCESS_INFORMATION::default();
        // A program that is made for a console would ask for the one of the process above, which has
        // none to share, and end before it begins. One that is made for windows never asks.
        // SAFETY: every text ends with a zero, the line may be written to, the start information is
        // the extended one that the flag announces, and no handle is inherited.
        let started = unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle().cast(),
                program.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                DETACHED_PROCESS | EXTENDED_STARTUPINFO_PRESENT,
                null(),
                null(),
                &start.StartupInfo,
                &mut made,
            )
        };
        if started == 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the call made both handles for this function.
        Ok(unsafe { Child::taken(&made) })
    }

    pub(crate) fn runs(&self) -> bool {
        // SAFETY: the handle is this value's own; the call does not wait.
        unsafe { WaitForSingleObject(self.handle(), 0) == WAIT_TIMEOUT }
    }

    pub(crate) fn id(&self) -> u32 {
        // SAFETY: the handle is this value's own.
        unsafe { GetProcessId(self.handle()) }
    }

    pub(crate) fn handle(&self) -> HANDLE {
        self.0.as_raw_handle().cast()
    }
}

/// A copy of one of this process's handles that a new process may inherit, in the table of the
/// process it is started under. It is closed there with this.
pub(crate) struct Handed<'a> {
    at: HANDLE,
    above: Option<&'a Above>,
}

impl<'a> Handed<'a> {
    /// `None` when `own` is no handle.
    pub(crate) fn of(own: HANDLE, above: Option<&'a Above>) -> Result<Option<Self>> {
        if own.is_null() || own == INVALID_HANDLE_VALUE {
            return Ok(None);
        }
        let mut at = null_mut();
        // SAFETY: the handle is this process's, both processes are open, and the copy is this
        // value's to close.
        let done = unsafe {
            let this = GetCurrentProcess();
            let to = above.map_or(this, Above::handle);
            DuplicateHandle(this, own, to, &mut at, 0, 1, DUPLICATE_SAME_ACCESS)
        };
        match done {
            0 => Err(Error::last_os_error()),
            _ => Ok(Some(Self { at, above })),
        }
    }

    /// Its value there.
    pub(crate) fn at(&self) -> HANDLE {
        self.at
    }
}

impl Drop for Handed<'_> {
    fn drop(&mut self) {
        // One that ended meanwhile closed all of its own.
        // SAFETY: the copy is this value's, in a process that is open. No other is made of it.
        unsafe {
            let of = self.above.map_or(GetCurrentProcess(), Above::handle);
            DuplicateHandle(
                of,
                self.at,
                null_mut(),
                null_mut(),
                0,
                0,
                DUPLICATE_CLOSE_SOURCE,
            );
        }
    }
}

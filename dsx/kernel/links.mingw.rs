//! A connection over a named pipe of Windows.
//!
//! The host's own pool of threads says when something ended, so no thread waits for a
//! connection.

use super::{Carrier, Link};
use std::ffi::c_void;
use std::io;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, StartThreadpoolIo,
    TrySubmitThreadpoolCallback, PTP_CALLBACK_INSTANCE, PTP_IO,
};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};

/// How long a program that has all its pipes in use may take to have another.
const BUSY_MS: u32 = 5000;

struct Asked {
    link: Arc<Link>,
    place: Vec<u16>,
}

/// Opens the pipe at `place` for `link`, on a thread of the host's pool: one whose program has
/// no pipe free is waited for, which no processor of the kernel does.
pub(super) fn carry(link: &Arc<Link>, place: &str) {
    let asked = Box::into_raw(Box::new(Asked {
        link: link.clone(),
        place: place.encode_utf16().chain(std::iter::once(0)).collect(),
    }));
    // SAFETY: the call back gets `asked` once, or never when this says so.
    if unsafe { TrySubmitThreadpoolCallback(Some(open), asked.cast(), std::ptr::null()) } == 0 {
        // SAFETY: nobody else has it.
        unsafe { Box::from_raw(asked) }.link.refused();
    }
}

unsafe extern "system" fn open(_: PTP_CALLBACK_INSTANCE, asked: *mut c_void) {
    // SAFETY: what `carry` handed over, once.
    let asked = unsafe { Box::from_raw(asked.cast::<Asked>()) };
    match Pipe::open(&asked.place) {
        Ok(pipe) => asked.link.answered(Box::new(pipe)),
        Err(_) => asked.link.refused(),
    }
}

/// One read or write under way. The host hands back the first field's address.
#[repr(C)]
struct Under {
    overlapped: OVERLAPPED,
    link: Arc<Link>,
    reads: bool,
}

struct Pipe {
    /// The pipe, until it is closed.
    handle: Mutex<Option<HANDLE>>,
    io: PTP_IO,
}

// SAFETY: both are the host's, for any thread to use.
unsafe impl Send for Pipe {}
// SAFETY: as above.
unsafe impl Sync for Pipe {}

impl Pipe {
    fn open(place: &[u16]) -> io::Result<Self> {
        let handle = loop {
            // SAFETY: the name ends with a zero. The other side may learn who this process
            // is, and may not act as it.
            let handle = unsafe {
                CreateFileW(
                    place.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                break handle;
            }
            let error = io::Error::last_os_error();
            // SAFETY: as above. It returns when a pipe is free, which another may take first.
            if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32)
                || unsafe { WaitNamedPipeW(place.as_ptr(), BUSY_MS) } == 0
            {
                return Err(error);
            }
        };
        // SAFETY: the handle was just opened for such use, and is closed when this fails.
        let io = unsafe {
            CreateThreadpoolIo(handle, Some(done), std::ptr::null_mut(), std::ptr::null())
        };
        if io == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: as above.
            unsafe { CloseHandle(handle) };
            return Err(error);
        }
        Ok(Self {
            handle: Mutex::new(Some(handle)),
            io,
        })
    }

    fn handle(&self) -> Option<HANDLE> {
        *self.handle.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn start(
        &self,
        link: &Arc<Link>,
        reads: bool,
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> bool {
        let Some(handle) = self.handle() else {
            return false;
        };
        let under = Box::into_raw(Box::new(Under {
            // SAFETY: zeros are a fresh one.
            overlapped: unsafe { std::mem::zeroed() },
            link: link.clone(),
            reads,
        }));
        // SAFETY: the pool is told before each one that it is to hear of, and told otherwise
        // when there is none after all.
        unsafe { StartThreadpoolIo(self.io) };
        if begin(handle, under.cast()) != 0 || unsafe { GetLastError() } == ERROR_IO_PENDING {
            return true;
        }
        // SAFETY: the host did not take it, so it is this function's again.
        unsafe {
            CancelThreadpoolIo(self.io);
            drop(Box::from_raw(under));
        }
        false
    }
}

unsafe extern "system" fn done(
    _: PTP_CALLBACK_INSTANCE,
    _: *mut c_void,
    overlapped: *mut c_void,
    result: u32,
    count: usize,
    _: PTP_IO,
) {
    // SAFETY: what `start` handed over, once.
    let under = unsafe { Box::from_raw(overlapped.cast::<Under>()) };
    let count = if result == 0 { count } else { 0 };
    if under.reads {
        under.link.came(count);
    } else {
        under.link.went(count);
    }
}

impl Carrier for Pipe {
    fn read(&self, link: &Arc<Link>, to: *mut u8, room: usize) -> bool {
        // SAFETY: the memory is the link's, which what is under way keeps.
        self.start(link, true, |handle, under| unsafe {
            ReadFile(handle, to, room as u32, std::ptr::null_mut(), under)
        })
    }

    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> bool {
        // SAFETY: as above.
        self.start(link, false, |handle, under| unsafe {
            WriteFile(handle, from, length as u32, std::ptr::null_mut(), under)
        })
    }

    fn cancel(&self) {
        if let Some(handle) = self.handle() {
            // SAFETY: the handle is open.
            unsafe { CancelIoEx(handle, std::ptr::null()) };
        }
    }

    fn close(&self) {
        let open = (self.handle.lock())
            .unwrap_or_else(|held| held.into_inner())
            .take();
        if let Some(handle) = open {
            // SAFETY: the one owner closes it, when nothing is under way.
            unsafe {
                CloseHandle(handle);
                CloseThreadpoolIo(self.io);
            }
        }
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.close();
    }
}

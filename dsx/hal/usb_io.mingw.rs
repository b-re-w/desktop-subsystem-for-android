//! Calls on an open device of Windows' that go on while nobody waits for them, and tell of their end on a
//! thread of Windows' own pool.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::ERROR_IO_PENDING;
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, StartThreadpoolIo,
    PTP_CALLBACK_INSTANCE, PTP_IO,
};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};

use super::{error_of, lock, numbered};
use crate::usb::Begun;

/// An open device, whose calls overlap.
pub(super) struct Io {
    pool: PTP_IO,
    pub(super) file: File,
}

/// Hears of the end of a call: the kernel's error number, how many bytes, and the bytes that it had.
pub(super) type End = Box<dyn FnOnce(u32, usize, Vec<u8>) + Send>;

/// A call that Windows has, until [`ended`].
#[repr(C)]
struct Operation {
    /// First, as Windows gives it back by this.
    overlapped: OVERLAPPED,
    bytes: Vec<u8>,
    end: Option<End>,
    going: Arc<Going>,
}

/// Where it is, for who takes it back.
struct Going {
    /// 0 once it is over.
    at: Mutex<usize>,
    io: Arc<Io>,
}

impl Begun for Going {
    fn cancel(&self) {
        let at = lock(&self.at);
        if *at != 0 {
            // SAFETY: it is not over while the lock is held, so what Windows was given is there.
            unsafe { CancelIoEx(self.io.file.as_raw_handle(), *at as *const OVERLAPPED) };
        }
    }
}

unsafe extern "system" fn ended(
    _: PTP_CALLBACK_INSTANCE,
    _: *mut c_void,
    overlapped: *mut c_void,
    error: u32,
    count: usize,
    _: PTP_IO,
) {
    // SAFETY: what `begin` gave Windows, which Windows is done with and gives back once.
    let mut operation = unsafe { Box::from_raw(overlapped.cast::<Operation>()) };
    *lock(&operation.going.at) = 0;
    let bytes = std::mem::take(&mut operation.bytes);
    if let Some(end) = operation.end.take() {
        end(numbered(error), count, bytes);
    }
}

impl Io {
    /// `file` was opened for calls that overlap.
    pub(super) fn new(file: File) -> Result<Arc<Io>, u32> {
        // SAFETY: an open file, which stays as long as what is made of it; the callback is this file's own.
        let pool =
            unsafe { CreateThreadpoolIo(file.as_raw_handle(), Some(ended), null_mut(), null()) };
        match pool {
            0 => Err(error_of(&io::Error::last_os_error())),
            _ => Ok(Arc::new(Io { pool, file })),
        }
    }

    /// Begins `call`, which is given where `bytes` are, how many, and what tells Windows of the call. It says what
    /// Windows' functions do: 0 for one that is not done at once. With an error `end` is not called.
    pub(super) fn begin(
        self: &Arc<Self>,
        bytes: Vec<u8>,
        end: End,
        call: impl FnOnce(*mut u8, u32, *mut OVERLAPPED) -> i32,
    ) -> Result<Arc<dyn Begun>, u32> {
        let going = Arc::new(Going {
            at: Mutex::new(0),
            io: Arc::clone(self),
        });
        let operation = Box::into_raw(Box::new(Operation {
            overlapped: OVERLAPPED::default(),
            bytes,
            end: Some(end),
            going: Arc::clone(&going),
        }));
        // Nobody finds it before it began, and its end waits for this lock.
        let mut at = lock(&going.at);
        // SAFETY: made above, and Windows' from the call on, until `ended`. Of what it holds only the overlapped
        // part and the bytes' room are used meanwhile.
        let (room, length, overlapped) = unsafe {
            let bytes = &mut (*operation).bytes;
            (
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                &raw mut (*operation).overlapped,
            )
        };
        // SAFETY: the pool's object is this value's.
        unsafe { StartThreadpoolIo(self.pool) };
        let done = call(room, length, overlapped);
        let error = io::Error::last_os_error();
        if done == 0 && error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            drop(at);
            // SAFETY: Windows did not take it, and no end is told of it.
            unsafe {
                CancelThreadpoolIo(self.pool);
                drop(Box::from_raw(operation));
            }
            return Err(error_of(&error));
        }
        *at = operation as usize;
        drop(at);
        Ok(going)
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        // SAFETY: each call holds this until its end was told, so none is on its way. This may be within the last
        // one's end, for which the pool waits before it lets go of what is its own.
        unsafe { CloseThreadpoolIo(self.pool) };
    }
}

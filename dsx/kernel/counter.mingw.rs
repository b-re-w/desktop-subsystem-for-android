//! Windows' word of the computer's sleep. It calls a program before the computer sleeps, waits
//! for up to two seconds until the call returns, and calls it again once the computer is awake. A
//! program in an app container may ask for it as any other.

use super::Sleep;
use std::ffi::c_void;
use std::io;
use std::sync::Arc;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExA, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

/// The word is a call (`DEVICE_NOTIFY_CALLBACK`).
const BY_CALL: u32 = 2;
/// The computer is about to sleep (`PBT_APMSUSPEND`).
const SLEEPS: u32 = 4;
/// It is awake again, whether or not somebody is there (`PBT_APMRESUMEAUTOMATIC`).
const AWAKE: u32 = 18;

/// `DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS`.
#[repr(C)]
struct Asked {
    call: unsafe extern "system" fn(*const c_void, u32, *const c_void) -> u32,
    context: *const c_void,
}

type Register = unsafe extern "system" fn(u32, *const Asked, *mut *mut c_void) -> u32;
type Unregister = unsafe extern "system" fn(*mut c_void) -> u32;

/// One of the power library's calls. It is not imported: only a process with a kernel needs the
/// library, and a guest process, which is a run of the same program, would hold it too.
fn call(name: &[u8]) -> io::Result<unsafe extern "system" fn() -> isize> {
    // SAFETY: both names end in a zero byte, and the library is one of the system's own.
    unsafe {
        let library = LoadLibraryExA(
            c"powrprof.dll".as_ptr().cast(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return Err(io::Error::last_os_error());
        }
        GetProcAddress(library, name.as_ptr()).ok_or_else(io::Error::last_os_error)
    }
}

unsafe extern "system" fn told(context: *const c_void, what: u32, _: *const c_void) -> u32 {
    // SAFETY: `Told::new` gave this pointer, and what it points at is never freed.
    let sleep = unsafe { &*context.cast::<Sleep>() };
    match what {
        SLEEPS => sleep.begins(),
        AWAKE => sleep.ended(),
        _ => {}
    }
    0
}

/// Windows tells of the sleep while this is there.
pub(super) struct Told(*mut c_void);

// SAFETY: the handle may be given back from any thread.
unsafe impl Send for Told {}
// SAFETY: as above; nothing else is done with it.
unsafe impl Sync for Told {}

impl Told {
    pub(super) fn new(sleep: &Arc<Sleep>) -> io::Result<Self> {
        // SAFETY: the call has this signature in the platform's headers.
        let register = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Register>(call(
                b"PowerRegisterSuspendResumeNotification\0",
            )?)
        };
        // A call may still run when the handle was given back, so this is kept for good. A process
        // starts one kernel.
        let context = Arc::into_raw(Arc::clone(sleep)).cast();
        let asked = Asked {
            call: told,
            context,
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: what is asked lives across the call, and the context for good.
        match unsafe { register(BY_CALL, &asked, &mut handle) } {
            0 => Ok(Told(handle)),
            why => Err(io::Error::from_raw_os_error(why as i32)),
        }
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        if let Ok(found) = call(b"PowerUnregisterSuspendResumeNotification\0") {
            // SAFETY: the call has this signature, and the handle is this value's own.
            unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, Unregister>(found)(
                    self.0,
                )
            };
        }
    }
}

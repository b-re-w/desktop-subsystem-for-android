//! COM for as long as the process runs.
//!
//! The Windows Runtime bindings keep the activation factory of each class they use in a
//! static, for the rest of the process. COM unloads the libraries those factories live in once
//! the last thread that uses COM has left it, whoever still holds them. A process whose threads
//! come and go must therefore hold COM itself, or the next call on a kept factory reads memory
//! that is gone and ends the process.

/// Keeps the process's multithreaded apartment until the process ends. Call it before the first
/// use of a Windows Runtime class; calling it again does nothing.
pub fn keep_for_process() {
    use windows_sys::Win32::System::Com::{CoIncrementMTAUsage, CO_MTA_USAGE_COOKIE};
    static KEPT: std::sync::Once = std::sync::Once::new();
    KEPT.call_once(|| {
        let mut cookie: CO_MTA_USAGE_COOKIE = std::ptr::null_mut();
        // SAFETY: an out pointer; the cookie is never given back, so the apartment stays.
        unsafe { CoIncrementMTAUsage(&mut cookie) };
    });
}

/// COM for the calling thread, in a single-threaded apartment, while it lives: what the
/// shell's objects and the dialogs that show on the thread need.
pub struct ComApartment {
    initialised: bool,
}

impl ComApartment {
    pub fn enter() -> ComApartment {
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // SAFETY: initialises COM for this thread; undone on drop when it succeeded.
        let result = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        ComApartment {
            initialised: result >= 0,
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialised {
            // SAFETY: balances the successful CoInitializeEx of this thread.
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
    }
}

// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! Windows brings a process's written instructions in for every processor when it is asked to.

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub(super) fn written(at: usize, length: usize) {
    // SAFETY: the bytes are the process's own memory; the call reads nothing of them, and a
    // failure leaves the caches as they were, which no address in the process makes happen.
    unsafe { FlushInstructionCache(GetCurrentProcess(), at as *const _, length) };
}

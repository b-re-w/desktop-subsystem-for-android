//! Passing the right to take the foreground to the one process that opens the window.
//!
//! Windows lets a process bring its window to the front only when it was given the right: it
//! is the foreground process, it received the last input, or a process that may set the
//! foreground passed the right on with `AllowSetForegroundWindow`. A guest app's window is
//! opened by its window host, which the window manager starts or tells to open it. So a
//! program the user acts in (the subsystem's settings app, its installer, its command line, an
//! app window) passes
//! the right to the window manager alone, and the window manager passes it to the one window
//! host that opens a focused window, at the moment it tells it to ([`pass_to`]). No process
//! hands the right to every process (`ASFW_ANY`).
//!
//! An app window that opens another app (Open in the guest's Settings) holds the right because
//! it is the foreground window. When the window manager opens a focused window in another
//! window host while a task window of one of its window hosts is in front, it asks that window
//! once, with [`WindowNames::pass_to_window_manager`], to pass the right to the window manager
//! ([`take_from_foreground_task_window`]), and then passes it on.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetClassNameW, GetForegroundWindow,
    GetWindowThreadProcessId, RegisterWindowMessageW, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
    SMTO_BLOCK,
};

use crate::window_names::{WindowNames, DSA_WINDOW_NAMES};

/// The class of DSA's window manager's hidden top-level window that hears Windows' settings
/// change. There is one window manager in a session, so the window of this class names its
/// process. DSA Settings and the APK installer look for the same name.
pub const WINDOW_MANAGER_CLASS: &str = DSA_WINDOW_NAMES.window_manager_class;

/// How long the window manager waits for the task window in front to pass the right on. The
/// window answers from its message loop at once; the bound only keeps a hung window host
/// from holding the window manager.
const PASS_ANSWER_MS: u32 = 1000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The process that made `window`, if any.
fn process_of(window: HWND) -> Option<u32> {
    if window.is_null() {
        return None;
    }
    let mut process = 0u32;
    // SAFETY: a window handle, which Windows checks, and a place for the ID.
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    (process != 0).then_some(process)
}

/// The process of the window manager whose window has the class
/// [`WindowNames::window_manager_class`] in this session, while it runs.
pub fn window_manager_process_id_of(names: &WindowNames) -> Option<u32> {
    let class = wide(names.window_manager_class);
    // SAFETY: a NUL-terminated class name that lives through the call.
    let window = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    process_of(window)
}

/// Passes this process's right to take the foreground to `process` alone. False when this
/// process has no right to pass, which is not an error: the window then opens where Windows
/// puts it.
pub fn pass_to(process: u32) -> bool {
    if process == 0 || process == std::process::id() {
        return false;
    }
    // SAFETY: no pointers.
    unsafe { AllowSetForegroundWindow(process) != 0 }
}

/// Passes this process's right to take the foreground to the window manager, which opens the
/// window the user asked for. False when the window manager does not run or this process has
/// no right to pass.
pub fn pass_to_window_manager_of(names: &WindowNames) -> bool {
    window_manager_process_id_of(names).is_some_and(pass_to)
}

/// The ID of the [`WindowNames::pass_to_window_manager`] message in this session: the message
/// the window manager sends the task window in front, to pass its right to take the foreground
/// to the window manager.
pub fn pass_to_window_manager_message_of(names: &WindowNames) -> u32 {
    let name = wide(names.pass_to_window_manager);
    // SAFETY: the name lives through the call.
    unsafe { RegisterWindowMessageW(name.as_ptr()) }
}

/// Whether `window` is a task window, of the class every window host gives them.
fn is_task_window(names: &WindowNames, window: HWND) -> bool {
    let mut class = [0u16; 64];
    // SAFETY: a buffer of the length given.
    let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
    length > 0 && String::from_utf16_lossy(&class[..length as usize]) == names.task_window_class
}

/// In the window manager, about to open a focused window in the window host `opener`: when
/// the window in front is a task window of another of its window hosts (`is_window_host`
/// says which processes are), asks it to pass its right to take the foreground to the window
/// manager, and waits for its answer. True when it was asked and answered.
pub fn take_from_foreground_task_window_of(
    names: &WindowNames,
    opener: u32,
    is_window_host: impl Fn(u32) -> bool,
) -> bool {
    // SAFETY: no arguments.
    let window = unsafe { GetForegroundWindow() };
    let Some(process) = process_of(window) else {
        return false;
    };
    if process == opener || !is_window_host(process) || !is_task_window(names, window) {
        return false;
    }
    let message = pass_to_window_manager_message_of(names);
    if message == 0 {
        return false;
    }
    let mut answer = 0usize;
    // SAFETY: a window handle, which Windows checks, and a place for the answer.
    let sent = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            PASS_ANSWER_MS,
            &mut answer,
        )
    };
    sent != 0
}

/// DSA's window manager's process in this session, while it runs.
pub fn window_manager_process_id() -> Option<u32> {
    window_manager_process_id_of(&DSA_WINDOW_NAMES)
}

/// Passes this process's right to take the foreground to DSA's window manager.
pub fn pass_to_window_manager() -> bool {
    pass_to_window_manager_of(&DSA_WINDOW_NAMES)
}

/// The ID of DSA's message that passes the right to take the foreground to its window manager.
pub fn pass_to_window_manager_message() -> u32 {
    pass_to_window_manager_message_of(&DSA_WINDOW_NAMES)
}

/// [`take_from_foreground_task_window_of`] DSA's task windows.
pub fn take_from_foreground_task_window(opener: u32, is_window_host: impl Fn(u32) -> bool) -> bool {
    take_from_foreground_task_window_of(&DSA_WINDOW_NAMES, opener, is_window_host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr3_the_window_manager_is_named_by_the_class_dsa_settings_looks_for() {
        // DSA Settings and the APK installer find the window manager by this name too.
        assert_eq!(WINDOW_MANAGER_CLASS, "DsaSystemSettings");
    }

    #[test]
    fn fr3_the_right_is_never_passed_to_no_process_or_to_this_one() {
        assert!(!pass_to(0));
        assert!(!pass_to(std::process::id()));
    }
}

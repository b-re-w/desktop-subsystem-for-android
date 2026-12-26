//! The windows of one app that are dialogs of others of its windows, as desktop guests have them.
//!
//! Windows keeps a window above the one that owns it, hides it with a minimized owner and keeps
//! it out of the taskbar. It also destroys it with its owner, which a guest's window must not be:
//! its app closes it. So a window whose owner closes stands alone first.

use std::collections::HashMap;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindow, GetWindowLongPtrW, IsWindowVisible, SetWindowLongPtrW, GWLP_HWNDPARENT, GWL_EXSTYLE,
    GW_HWNDPREV, GW_OWNER, WS_EX_APPWINDOW,
};

use crate::window_words::owner_of;

/// Gives each of `open`, the app's task windows, the owner its app said it has, while that window
/// is open. `said` is what the app said of a task's window. Called whenever a window opened, one
/// is about to be destroyed (and is out of `open`), or an app said something new.
///
/// # Safety
///
/// The windows are live ones of the calling thread.
pub unsafe fn follow(
    open: &HashMap<i32, HWND>,
    said: impl Fn(i32) -> Option<i32>,
) -> Result<(), String> {
    let mut told = Ok(());
    let there = |task_id: i32| said(task_id).filter(|owner| open.contains_key(owner));
    let mut owned = Vec::new();
    for (task_id, hwnd) in open {
        let hwnd = *hwnd;
        let owner = owner_of(*task_id, there).and_then(|owner| open.get(&owner).copied());
        let before = GetWindow(hwnd, GW_OWNER);
        if owner.unwrap_or(std::ptr::null_mut()) == before {
            continue;
        }
        if !before.is_null() {
            // Every old owner goes before a new one comes: two windows that change places would
            // own each other in between.
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
        }
        if owner.is_none() || before.is_null() {
            told = told.and(in_taskbar(hwnd, owner.is_none()));
        }
        owned.extend(owner.map(|owner| (hwnd, owner)));
    }
    for (hwnd, owner) in owned {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner as isize);
        if !is_above(hwnd, owner) {
            // Windows puts the two in order only when one of them is moved in it.
            super::overlay::above_owner(hwnd, owner);
        }
    }
    told
}

/// Puts the window in the taskbar, or takes it out.
unsafe fn in_taskbar(hwnd: HWND, listed: bool) -> Result<(), String> {
    let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let bit = WS_EX_APPWINDOW as isize;
    let style = if listed { style | bit } else { style & !bit };
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
    if IsWindowVisible(hwnd) == 0 {
        // The taskbar reads the style when the window is shown.
        return Ok(());
    }
    super::taskbar::list(hwnd, listed)
}

unsafe fn is_above(hwnd: HWND, owner: HWND) -> bool {
    let mut at = GetWindow(owner, GW_HWNDPREV);
    while !at.is_null() {
        if at == hwnd {
            return true;
        }
        at = GetWindow(at, GW_HWNDPREV);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, IsWindow, WS_OVERLAPPEDWINDOW,
    };

    /// A window that is never shown.
    unsafe fn window() -> HWND {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let none = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class.as_ptr(),
            std::ptr::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            10,
            10,
            none,
            none,
            none,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn listed(hwnd: HWND) -> bool {
        GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_APPWINDOW != 0
    }

    #[test]
    fn l_fr4_a_dialog_is_above_its_window_and_outlives_it() {
        // SAFETY: windows of this thread, destroyed here.
        unsafe {
            let dialog = window();
            let parent = window();
            let mut open = HashMap::from([(2, dialog)]);
            let said = |task_id: i32| (task_id == 2).then_some(1);
            // The window it is a dialog of opens after it.
            follow(&open, said).unwrap();
            assert!(GetWindow(dialog, GW_OWNER).is_null() && listed(dialog));
            open.insert(1, parent);
            follow(&open, said).unwrap();
            assert_eq!(GetWindow(dialog, GW_OWNER), parent);
            assert!(is_above(dialog, parent));
            assert!(!listed(dialog) && listed(parent));
            // Said the other way round.
            follow(&open, |task_id| (task_id == 1).then_some(2)).unwrap();
            assert_eq!(GetWindow(parent, GW_OWNER), dialog);
            assert!(GetWindow(dialog, GW_OWNER).is_null() && listed(dialog));
            follow(&open, said).unwrap();
            // The window goes; its dialog is its app's to close.
            open.remove(&1);
            follow(&open, said).unwrap();
            DestroyWindow(parent);
            assert_ne!(IsWindow(dialog), 0);
            assert!(listed(dialog));
            DestroyWindow(dialog);
        }
    }
}

//! How the pointer looks over a window whose app says so: the desktop's own pointer of a
//! meaning, a picture of the app's, or none ([`PointerLook`]).

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyCursor, GetCursorPos, LoadCursorW, SendMessageW, SetCursor, WindowFromPoint, HCURSOR,
    IDC_APPSTARTING, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_SETCURSOR,
};

use crate::window_words::{PointerLook, PointerShape};

/// The pointer a window shows over what is its app's.
pub enum ShownPointer {
    /// One of the desktop's, which are never destroyed; null shows none.
    Desktops(HCURSOR),
    /// Made for this window, and destroyed with it or with the next.
    Own(HCURSOR),
}

impl ShownPointer {
    /// The pointer `look` asks for. The arrow stands in for a picture that could not be made.
    pub fn new(look: &PointerLook) -> ShownPointer {
        // SAFETY: it loads one of the desktop's own pointers.
        let desktops =
            |id| ShownPointer::Desktops(unsafe { LoadCursorW(std::ptr::null_mut(), id) });
        match look {
            PointerLook::Hidden => ShownPointer::Desktops(std::ptr::null_mut()),
            PointerLook::Shape(shape) => desktops(desktop_pointer(*shape)),
            PointerLook::Image(image) => {
                let size = (image.width, image.height);
                let pixels = image.straight_bgra();
                match super::live_icon::icon_or_pointer(&pixels, size, Some(image.hot)) {
                    made if made.is_null() => desktops(IDC_ARROW),
                    made => ShownPointer::Own(made),
                }
            }
        }
    }

    /// Shows it now, from the window's `WM_SETCURSOR`.
    pub fn show(&self) {
        let (ShownPointer::Desktops(pointer) | ShownPointer::Own(pointer)) = self;
        // SAFETY: a pointer that lives as long as this does, or none.
        unsafe { SetCursor(*pointer) };
    }
}

impl Drop for ShownPointer {
    fn drop(&mut self) {
        if let ShownPointer::Own(pointer) = self {
            // SAFETY: made for this window, which shows another one by now or is gone.
            unsafe { DestroyCursor(*pointer) };
        }
    }
}

/// The desktop's pointer for `shape`. Windows has fewer than the shapes are; one it lacks takes
/// the nearest in meaning.
fn desktop_pointer(shape: PointerShape) -> *const u16 {
    use PointerShape as S;
    match shape {
        S::Default | S::ContextMenu | S::Alias | S::Copy => IDC_ARROW,
        S::Help => IDC_HELP,
        S::Pointer | S::Grab | S::Grabbing => IDC_HAND,
        S::Progress => IDC_APPSTARTING,
        S::Wait => IDC_WAIT,
        S::Cell | S::Crosshair | S::ZoomIn | S::ZoomOut => IDC_CROSS,
        S::Text | S::VerticalText => IDC_IBEAM,
        S::Move | S::AllScroll => IDC_SIZEALL,
        S::NoDrop | S::NotAllowed => IDC_NO,
        S::EResize | S::WResize | S::EwResize | S::ColResize => IDC_SIZEWE,
        S::NResize | S::SResize | S::NsResize | S::RowResize => IDC_SIZENS,
        S::NeResize | S::SwResize | S::NeswResize => IDC_SIZENESW,
        S::NwResize | S::SeResize | S::NwseResize => IDC_SIZENWSE,
    }
}

/// Has the pointer take its new look now when it is over `hwnd`, as Windows asks for one only
/// once it moves. Whether the window holds the mouse, and so shows its app's look wherever the
/// pointer is.
///
/// # Safety
///
/// `hwnd` is a live window of the calling thread.
pub unsafe fn look_again(hwnd: HWND) -> bool {
    if GetCapture() == hwnd {
        return true;
    }
    let mut at = std::mem::zeroed();
    if GetCursorPos(&mut at) != 0 && WindowFromPoint(at) == hwnd {
        let point = ((at.y as u32) << 16 | (at.x as u32 & 0xffff)) as i32 as LPARAM;
        let part = SendMessageW(hwnd, WM_NCHITTEST, 0, point);
        let what = (WM_MOUSEMOVE << 16 | (part as u32 & 0xffff)) as LPARAM;
        SendMessageW(hwnd, WM_SETCURSOR, hwnd as usize, what);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window_words::PointerImage;
    use std::sync::Arc;

    #[test]
    fn l_fr5_every_shape_has_a_pointer_and_a_picture_becomes_one() {
        for shape in PointerShape::ALL {
            let shown = ShownPointer::new(&PointerLook::Shape(shape));
            assert!(matches!(shown, ShownPointer::Desktops(pointer) if !pointer.is_null()));
        }
        let image = PointerImage::new(3, 2, (1, 1), vec![255; 24]).unwrap();
        let shown = ShownPointer::new(&PointerLook::Image(Arc::new(image)));
        assert!(matches!(shown, ShownPointer::Own(_)));
        let hidden = ShownPointer::new(&PointerLook::Hidden);
        assert!(matches!(hidden, ShownPointer::Desktops(pointer) if pointer.is_null()));
    }
}

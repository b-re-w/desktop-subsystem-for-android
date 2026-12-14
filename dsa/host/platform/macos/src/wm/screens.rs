//! The screens of the Mac and the title bar band a task window shows on each, measured on the
//! window manager's main thread, which runs AppKit, for its manager thread: the manager tells
//! the guest the band at each density so a task's first window has its icon and caption
//! buttons where they will be, and picks the screen a new task's window opens on. Measured
//! when the window manager starts and when AppKit says the screens changed
//! (`NSApplicationDidChangeScreenParametersNotification`: a screen came or went, or its scale
//! or work area changed), never on a timer; each measure wakes the manager
//! (`ManagerEvent::MonitorsChanged`).

use std::sync::{Arc, Mutex};

use block2::RcBlock;
use dsa_host_core::compositor::caption::CaptionBand;
use dsa_host_core::compositor::window_monitor::DesktopMonitor;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;

use crate::objc::{class, ns_string, CGRect};

/// What wakes the manager when the screens were measured again.
type Changed = Arc<dyn Fn() + Send + Sync>;

/// The screens as last measured, each with its band, and what wakes the manager.
type Slot = (Vec<(DesktopMonitor, CaptionBand)>, Option<Changed>);

static SLOT: Mutex<Slot> = Mutex::new((Vec::new(), None));

fn slot() -> std::sync::MutexGuard<'static, Slot> {
    SLOT.lock().unwrap_or_else(|e| e.into_inner())
}

/// The manager listens: each later measure wakes it through `changed`. It reads the screens
/// measured so far itself when it starts.
pub fn listen(changed: Changed) {
    slot().1 = Some(changed);
}

/// The screens as last measured: the first is the main one (the one with the menu bar).
pub fn monitors() -> Vec<DesktopMonitor> {
    slot()
        .0
        .iter()
        .map(|(monitor, _)| monitor.clone())
        .collect()
}

/// The title bar band a task window shows on a screen of `dpi`, as measured; none when no
/// screen of that DPI was measured, which the guest is then not told of.
pub fn band_at(dpi: u32) -> CaptionBand {
    slot()
        .0
        .iter()
        .find(|(monitor, _)| monitor.dpi == dpi)
        .map(|(_, band)| *band)
        .unwrap_or_default()
}

/// Measures the screens and wakes the manager.
fn measured() {
    let screens = unsafe { measure() };
    if screens.is_empty() {
        return;
    }
    let changed = {
        let mut slot = slot();
        slot.0 = screens;
        slot.1.clone()
    };
    if let Some(changed) = changed {
        changed();
    }
}

/// Each screen as a desktop monitor, with the band a task window shows there. Its ID is the
/// screen's display number (`NSScreenNumber`), which names the same screen whatever order
/// AppKit lists them in; its work area is its visible frame (without the menu bar and the
/// Dock), in points from the main screen's top left.
unsafe fn measure() -> Vec<(DesktopMonitor, CaptionBand)> {
    let bands = crate::compositor::window::screen_bands();
    let Ok(screens_class) = class(c"NSScreen") else {
        return Vec::new();
    };
    let screens: *mut AnyObject = msg_send![screens_class, screens];
    if screens.is_null() {
        return Vec::new();
    }
    let count: usize = msg_send![screens, count];
    let mut main_height = 0.0;
    let mut measured = Vec::with_capacity(count);
    // `screen_bands` lists the screens in the same order.
    for (index, (dpi, band)) in bands.into_iter().enumerate().take(count) {
        let screen: *mut AnyObject = msg_send![screens, objectAtIndex: index];
        let frame: CGRect = msg_send![screen, frame];
        if index == 0 {
            main_height = frame.size.height;
        }
        let visible: CGRect = msg_send![screen, visibleFrame];
        let description: *mut AnyObject = msg_send![screen, deviceDescription];
        let number: *mut AnyObject = if description.is_null() {
            std::ptr::null_mut()
        } else {
            msg_send![description, objectForKey: &*ns_string("NSScreenNumber")]
        };
        let id = if number.is_null() {
            format!("screen-{index}")
        } else {
            let number: u32 = msg_send![number, unsignedIntValue];
            number.to_string()
        };
        let left = visible.origin.x.round() as i32;
        let top = (main_height - (visible.origin.y + visible.size.height)).round() as i32;
        let work = (
            left,
            top,
            left + visible.size.width.round() as i32,
            top + visible.size.height.round() as i32,
        );
        let monitor = DesktopMonitor {
            id,
            dpi,
            main: index == 0,
            work,
        };
        measured.push((monitor, band));
    }
    measured
}

/// Measures the screens now and whenever they change, for as long as the window manager runs.
/// Call on the main thread.
pub fn watch() {
    measured();
    unsafe {
        let Ok(centers) = class(c"NSNotificationCenter") else {
            return;
        };
        let center: *mut AnyObject = msg_send![centers, defaultCenter];
        let Ok(queues) = class(c"NSOperationQueue") else {
            return;
        };
        let main_queue: *mut AnyObject = msg_send![queues, mainQueue];
        if center.is_null() || main_queue.is_null() {
            return;
        }
        let changed = RcBlock::new(|_note: *mut AnyObject| measured());
        let none: *mut AnyObject = std::ptr::null_mut();
        let observer: Option<Retained<AnyObject>> = msg_send![
            center,
            addObserverForName: &*ns_string("NSApplicationDidChangeScreenParametersNotification"),
            object: none,
            queue: main_queue,
            usingBlock: &*changed
        ];
        // The window manager watches until it quits, which ends the process.
        std::mem::forget(observer);
    }
}

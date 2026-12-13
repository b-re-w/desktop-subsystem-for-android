//! The Objective-C helpers of the macOS host: the shared core's ([`dsx_base::objc`]), and what
//! only this host's windows need: AppKit, Core Animation and Metal, and work handed to the
//! main thread.

use std::ffi::c_void;

use objc2::msg_send;
use objc2::runtime::AnyObject;

pub use dsx_base::objc::*;

#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}
#[link(name = "Metal", kind = "framework")]
extern "C" {}

extern "C" fn run_boxed(context: *mut c_void) {
    let work = unsafe { Box::from_raw(context as *mut Box<dyn FnOnce() + Send>) };
    // A panic in one piece of window work must not unwind into the run loop and take the
    // whole host down; it is reported and the run loop goes on.
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        eprintln!("dsa: a piece of window work failed and was skipped");
    }
}

/// Runs `work` on the main thread: now if this is the main thread, otherwise on its next turn
/// of the run loop.
pub fn on_main(work: impl FnOnce() + Send + 'static) {
    if is_main_thread() {
        work();
        return;
    }
    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(work));
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            Box::into_raw(boxed) as *mut c_void,
            run_boxed,
        );
    }
}

/// [`on_main`] as the shared core takes it ([`OnMain`]).
pub const ON_MAIN: OnMain = on_main_boxed;

fn on_main_boxed(work: Box<dyn FnOnce() + Send>) {
    on_main(work);
}

/// Brings this background program's panel (share, print, passkeys) to the front while it
/// stays an accessory app: no Dock icon and no menu bar. `app` is `NSApplication.shared`.
/// The policy is set again around the activation, so nothing that ran in between (a privacy
/// prompt, a framework's own activation) leaves the program a regular app, which macOS would
/// show in the Dock as a second DSA.
///
/// # Safety
///
/// `app` is the shared NSApplication or null, and this runs on the main thread.
pub unsafe fn activate_as_accessory(app: *mut AnyObject) {
    if app.is_null() {
        return;
    }
    // NSApplicationActivationPolicyAccessory.
    let _: bool = msg_send![app, setActivationPolicy: 1isize];
    let _: () = msg_send![app, activateIgnoringOtherApps: true];
    let _: bool = msg_send![app, setActivationPolicy: 1isize];
}

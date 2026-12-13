//! The Mac's displays: the refresh rate of the fastest and the scale of the main one, read from
//! Core Graphics.
//!
//! The subsystem's service runs in the user's login session on a Mac, so it reads the
//! displays' current modes itself, every [`MONITOR_POLL`] ([`follow`]), and hands the fastest
//! rate to the guest's session.

use std::ffi::c_void;
use std::sync::Weak;

use super::{
    dpi_from_mode, fastest, follow_monitors, hz_from_mode_rate, MonitorRefresh, MONITOR_POLL,
};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
    fn CGDisplayModeGetRefreshRate(mode: *mut c_void) -> f64;
    fn CGDisplayModeRelease(mode: *mut c_void);
    fn CGMainDisplayID() -> u32;
    fn CGDisplayModeGetWidth(mode: *mut c_void) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: *mut c_void) -> usize;
}

/// The DPI of the Mac's main display (96 is 100%, 192 a Retina display at 2x), or `None` when
/// Core Graphics does not say. The guest starts at the density of a window there.
pub fn main_display_dpi() -> Option<u32> {
    // SAFETY: plain calls; the copied mode is released.
    unsafe {
        let mode = CGDisplayCopyDisplayMode(CGMainDisplayID());
        if mode.is_null() {
            return None;
        }
        let dpi = dpi_from_mode(
            CGDisplayModeGetPixelWidth(mode),
            CGDisplayModeGetWidth(mode),
        );
        CGDisplayModeRelease(mode);
        dpi
    }
}

/// More displays than any Mac drives.
const MAX_DISPLAYS: usize = 32;

/// The refresh rate of the Mac's fastest display, in hertz, or `None` when Core Graphics names
/// no display's rate.
pub fn fastest_display_hz() -> Option<u32> {
    let mut displays = [0u32; MAX_DISPLAYS];
    let mut count = 0u32;
    // SAFETY: the buffer holds MAX_DISPLAYS IDs and the count is a valid pointer.
    let error =
        unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, displays.as_mut_ptr(), &mut count) };
    if error != 0 {
        return None;
    }
    let rates = displays[..(count as usize).min(MAX_DISPLAYS)]
        .iter()
        .map(|&display| {
            // SAFETY: a display ID Core Graphics just listed; the copied mode is released.
            unsafe {
                let mode = CGDisplayCopyDisplayMode(display);
                if mode.is_null() {
                    return 0;
                }
                let rate = CGDisplayModeGetRefreshRate(mode);
                CGDisplayModeRelease(mode);
                hz_from_mode_rate(rate)
            }
        });
    fastest(rates)
}

/// Hands the fastest display's rate to `session` until it is gone. Run it on a thread of its
/// own.
pub fn follow<S: MonitorRefresh + ?Sized>(session: Weak<S>) {
    follow_monitors(session, fastest_display_hz, MONITOR_POLL);
}

//! The Mac's displays: the refresh rate of the fastest and the scale of the main one, read from
//! Core Graphics.
//!
//! A program that runs AppKit in the user's login session hears each change of a display's mode,
//! and each display that comes or goes, from Core Graphics ([`follow`]).

use std::ffi::c_void;
use std::sync::OnceLock;

use super::{dpi_from_mode, fastest, hz_from_mode_rate};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
    fn CGDisplayModeGetRefreshRate(mode: *mut c_void) -> f64;
    fn CGDisplayModeRelease(mode: *mut c_void);
    fn CGDisplayRegisterReconfigurationCallback(
        callback: extern "C" fn(u32, u32, *mut c_void),
        context: *mut c_void,
    ) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayModeGetWidth(mode: *mut c_void) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: *mut c_void) -> usize;
    fn CGDisplayBounds(display: u32) -> Rect;
}

/// Core Graphics' `CGRect`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// One of the Mac's displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    /// Its size in physical pixels, as it is turned.
    pub width: u32,
    pub height: u32,
    /// Its DPI (96 is 100%), when Core Graphics says.
    pub dpi: Option<u32>,
    /// Whether it is the main display.
    pub main: bool,
}

/// The displays the Mac shows its desktop on, or `None` when Core Graphics does not list them.
pub fn connected_displays() -> Option<Vec<Display>> {
    // SAFETY: a plain call.
    let main = unsafe { CGMainDisplayID() };
    let displays = active_displays()?;
    Some(
        displays
            .into_iter()
            .filter_map(|display| {
                // SAFETY: a display ID Core Graphics just listed; the copied mode is released.
                let (pixels, points, bounds) = unsafe {
                    let mode = CGDisplayCopyDisplayMode(display);
                    if mode.is_null() {
                        return None;
                    }
                    let pixels = CGDisplayModeGetPixelWidth(mode);
                    let points = CGDisplayModeGetWidth(mode);
                    CGDisplayModeRelease(mode);
                    (pixels, points, CGDisplayBounds(display))
                };
                let (width, height) =
                    size_in_pixels(pixels, points, (bounds.width, bounds.height))?;
                Some(Display {
                    width,
                    height,
                    dpi: dpi_from_mode(pixels, points),
                    main: display == main,
                })
            })
            .collect(),
    )
}

/// The size in pixels of a display whose mode is `pixels` wide for `points` points, and which
/// takes `bounds` points of the desktop. Only the bounds are turned with the display.
fn size_in_pixels(pixels: usize, points: usize, bounds: (f64, f64)) -> Option<(u32, u32)> {
    if pixels == 0 || points == 0 {
        return None;
    }
    let scale = pixels as f64 / points as f64;
    Some((
        (bounds.0 * scale).round() as u32,
        (bounds.1 * scale).round() as u32,
    ))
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

/// The displays the desktop is shown on.
fn active_displays() -> Option<Vec<u32>> {
    let mut displays = [0u32; MAX_DISPLAYS];
    let mut count = 0u32;
    // SAFETY: the buffer holds MAX_DISPLAYS IDs and the count is a valid pointer.
    let error =
        unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, displays.as_mut_ptr(), &mut count) };
    if error != 0 {
        return None;
    }
    Some(displays[..(count as usize).min(MAX_DISPLAYS)].to_vec())
}

/// The refresh rate of the Mac's fastest display, in hertz, or `None` when Core Graphics names
/// no display's rate.
pub fn fastest_display_hz() -> Option<u32> {
    let rates = active_displays()?.into_iter().map(|display| {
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

/// `kCGDisplayBeginConfigurationFlag`: the displays are about to change, and are as before yet.
const BEGINS: u32 = 1;

/// What is told of each change, for as long as the program runs.
static CHANGED: OnceLock<Box<dyn Fn(Option<u32>) + Send + Sync>> = OnceLock::new();

extern "C" fn reconfigured(_display: u32, flags: u32, _context: *mut c_void) {
    if flags & BEGINS != 0 {
        return;
    }
    if let Some(changed) = CHANGED.get() {
        changed(fastest_display_hz());
    }
}

/// Tells `changed` the fastest display's rate now, and each time a display changed, came or
/// went, for as long as the program runs. Call it once, on the main thread of a program that
/// runs AppKit there: Core Graphics tells its changes on that thread.
pub fn follow(changed: impl Fn(Option<u32>) + Send + Sync + 'static) -> Result<(), String> {
    if CHANGED.set(Box::new(changed)).is_err() {
        return Err("the displays are followed already".into());
    }
    // SAFETY: a callback of the program's own, which lives as long as it, and no context.
    let error =
        unsafe { CGDisplayRegisterReconfigurationCallback(reconfigured, std::ptr::null_mut()) };
    if let Some(changed) = CHANGED.get() {
        changed(fastest_display_hz());
    }
    if error != 0 {
        return Err(format!(
            "Core Graphics does not tell of its displays (error {error})"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr4_a_displays_size_is_in_pixels_and_as_it_is_turned() {
        // A Retina display at 2x, a display at 1x, and that one turned on its side.
        assert_eq!(
            size_in_pixels(2880, 1440, (1440.0, 900.0)),
            Some((2880, 1800))
        );
        assert_eq!(
            size_in_pixels(1920, 1920, (1920.0, 1080.0)),
            Some((1920, 1080))
        );
        assert_eq!(
            size_in_pixels(1920, 1920, (1080.0, 1920.0)),
            Some((1080, 1920))
        );
        assert_eq!(size_in_pixels(0, 0, (0.0, 0.0)), None);
    }
}

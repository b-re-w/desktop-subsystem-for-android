//! DSA's widget windows measured in Android's display numbers (the shared core's geometry).

use dsx_window::compositor::display_model::DisplayModel;

use crate::widgets::{self, Placement};

pub use dsx_window::widget_windows::geometry::*;

/// Android's sizes for DSA's widget windows.
pub struct AndroidDisplay;

impl GuestDisplay for AndroidDisplay {
    fn model() -> &'static DisplayModel {
        &crate::DISPLAY_MODEL
    }

    fn name() -> &'static str {
        crate::IDENTITY.guest
    }
}

/// Android's density for a monitor of `dpi`: 130 at a scale of 100%, as Android's desktop dp
/// is 1/117.23 inch and a device-independent pixel 1/96 inch.
pub fn android_density(dpi: u32) -> u32 {
    guest_density(&crate::DISPLAY_MODEL, dpi)
}

/// `dp` of Android's at a monitor of `dpi`, in pixels, rounded to the nearest: 0.819 of a
/// device-independent pixel each.
pub fn px_of_dp(dp: u32, dpi: u32) -> i32 {
    px_of_guest_dp(&crate::DISPLAY_MODEL, dp, dpi)
}

/// `px` pixels at a monitor of `dpi`, in Android's dp, rounded to the nearest.
pub fn dp_of_px(px: i32, dpi: u32) -> u32 {
    guest_dp_of_px(&crate::DISPLAY_MODEL, px, dpi)
}

/// The size of a widget's window on a monitor of `dpi`, in pixels.
pub fn window_size(placement: &Placement, dpi: u32) -> (i32, i32) {
    window_size_for(&crate::DISPLAY_MODEL, placement, dpi)
}

/// The placement of a window at `x`, `y` of `width` by `height` pixels on a monitor of `dpi`.
pub fn placement_of(x: i32, y: i32, width: i32, height: i32, dpi: u32) -> Placement {
    placement_for(&crate::DISPLAY_MODEL, x, y, width, height, dpi)
}

/// The smallest a widget's window may be made on a monitor of `dpi`, in pixels.
pub fn min_window_size(provider: &widgets::WidgetProvider, dpi: u32) -> (i32, i32) {
    min_window_size_for(&crate::DISPLAY_MODEL, provider, dpi)
}

/// The largest a widget's window may be made on a monitor of `dpi`, in pixels: the widget's
/// maximum, and its default along a side it cannot be resized along.
pub fn max_window_size(provider: &widgets::WidgetProvider, dpi: u32) -> (i32, i32) {
    max_window_size_for(&crate::DISPLAY_MODEL, provider, dpi)
}

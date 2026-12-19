//! Where a renderer's frames go: the window manager's side of each display's frames, which a
//! renderer either reads back to memory or copies into a surface the window manager gave it.

use std::ffi::c_void;

/// Where the renderer's frames go.
pub trait FrameSink: Send + Sync {
    /// Display `display_id`'s newest frame, read back: `width` by `height` RGBA pixels, rows
    /// from the top without padding.
    fn pixels(&self, display_id: u32, width: u32, height: u32, rgba: &[u8]);
    /// The host's frame surface (on macOS an `IOSurfaceRef`, BGRA, at least `width` by
    /// `height`) to copy display `display_id`'s next frame into, or null to drop the frame. It
    /// must stay valid until the next call for the display returns another one.
    fn target(&self, display_id: u32, width: u32, height: u32) -> *mut c_void;
    /// The frame is in the surface [`FrameSink::target`] gave, filling its top-left `width`
    /// by `height` pixels.
    fn copied(&self, display_id: u32, width: u32, height: u32);
}

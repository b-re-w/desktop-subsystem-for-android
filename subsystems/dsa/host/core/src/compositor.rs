//! Platform-neutral graphics stream bookkeeping, renderer interfaces, and the rules for
//! task windows.
//!
//! The compositor receives guest graphics streams over the transport and delegates them
//! to a [`GraphicsRenderer`]. [`task_windows`] decides which window each task has and
//! which window each display's frames go to, [`window_hosts`] which app window host
//! shows each window, [`window_sizing`] how a window's size and scale reach its task,
//! [`frame_follow`] keeps a window at the size of the frame it shows, [`resize_pacing`]
//! sends a drag's sizes no faster than the app draws them, [`resize_queue`] holds and folds
//! the sizes that wait for it,
//! [`resize_latency`] measures how long a resized window waits for a frame of its new
//! size, [`frame_buffers`] keeps a window's buffers at one size while it is resized,
//! [`shown_windows`] says whether any window is shown, which lets the guest sleep, and
//! [`visible_change`] when a press first visibly changes a window, and [`frame_stall`] when
//! the guest has drawn nothing since a GPU reset, so Android is restarted;
//! [`caption`] lays out and draws the title bar a window draws over its app, and
//! [`caption_pieces`] splits it so its buttons, and the right middle button, move with the
//! window's content in a resize, and its band's colour reaches them;
//! [`early_frames`] keeps a task's first frames until its window host connects, and
//! [`splash`] draws what a window shows before its first frame, [`boot_splash`] how the
//! window shown while Android starts is sized and fades, [`boot_animation`] what it shows,
//! and [`robot_head`] the robot head its title bar and its taskbar item carry;
//! [`window_mode`] says whether a window fills its monitor or floats as picture-in-picture;
//! the platform only carries it out. [`window_manager`] holds the window manager's rules,
//! which use all of these, behind the calls each platform makes for them, and
//! [`own_windows`] those calls where the windows are the window manager's own.

pub mod boot_animation;
pub mod boot_splash;
pub mod frame_stall;
pub mod gpu_reset;
pub mod overlay_windows;
pub mod own_windows;
pub mod robot_head;
pub mod task_watch;
pub mod task_windows;
pub mod window_hosts;
pub mod window_manager;
/// The items DSA adds to a task window's menu (the shared core's), under the names DSA's hosts
/// use.
pub mod window_menu {
    pub use dsx_window::compositor::window_menu::*;
    pub use dsx_window::compositor::window_menu::{
        guest_items as android_items, GuestItem as AndroidItem,
    };
}
pub mod window_monitor;

// The rules that name no guest are in the shared core's window layer.
pub use dsx_window::compositor::{
    blank_frames, blank_windows, caption_icon, caption_pieces, display_model, early_frames,
    frame_buffers, frame_follow, frame_requests, grown_window, idle_device, manager_looks,
    manager_wake, present_watch, program_exit, resize_latency, resize_pacing, resize_queue,
    shown_windows, surface_calls, visible_change, window_buffers, window_mode, window_reconnect,
    window_tasks,
};

/// The title bar a task window draws over its app (the shared core's), with the band of an app
/// that draws its own title bar as high as Android's Chrome needs ([`crate::DISPLAY_MODEL`]).
pub mod caption {
    pub use dsx_window::compositor::caption::*;

    use crate::DISPLAY_MODEL;

    /// `dp` density-independent pixels at `density_dpi`, in pixels, rounded as Android turns a
    /// dimension resource into pixels (`TypedValue.complexToDimensionPixelSize`).
    pub fn dp_to_pixels(dp: u32, density_dpi: u32) -> u32 {
        dsx_window::compositor::caption::dp_to_pixels(&DISPLAY_MODEL, dp, density_dpi)
    }

    /// The height of the title bar band of a window at `dpi` whose app draws its own title bar.
    pub fn app_drawn_band_height(caption_height: u32, dpi: u32) -> u32 {
        dsx_window::compositor::caption::app_drawn_band_height(caption_height, dpi, &DISPLAY_MODEL)
    }

    /// The band a window at `dpi` whose standard caption is `caption_height` pixels high
    /// reports for its Android task.
    pub fn window_band(caption_height: u32, dpi: u32, forced: bool) -> CaptionBand {
        dsx_window::compositor::caption::window_band(caption_height, dpi, forced, &DISPLAY_MODEL)
    }
}

/// How a window's size and scale reach its task (the shared core's), worked out with
/// Android's numbers ([`crate::DISPLAY_MODEL`]).
pub mod window_sizing {
    pub use dsx_window::compositor::window_sizing::*;

    use crate::DISPLAY_MODEL;
    use dsx_window::compositor::window_sizing as core;

    /// Android's default density: a length in dp is `dp x density / 160` pixels.
    pub const BASE_DENSITY: u32 = DISPLAY_MODEL.base_density;

    /// Android's density on a monitor at a scale of 100%: [`density_for_dpi`] of [`BASE_DPI`].
    pub const DENSITY_AT_BASE_DPI: u32 = DISPLAY_MODEL.density_at_base_dpi;

    /// The smallest a task window's client area gets, in dp in each direction: the smallest
    /// task Android's own freeform windows let a user make.
    pub const MIN_CLIENT_DP: u32 = DISPLAY_MODEL.min_client_dp;

    /// The density an Android task draws at on a monitor of `dpi`.
    pub fn density_for_dpi(dpi: u32) -> u32 {
        core::density_for_dpi(&DISPLAY_MODEL, dpi)
    }

    /// The smallest client area an Android task's window on a monitor of `dpi` may have.
    pub fn min_client_size(
        dpi: u32,
        max: Option<(u32, u32)>,
        task: Option<(u32, u32)>,
    ) -> (u32, u32) {
        core::min_client_size(&DISPLAY_MODEL, dpi, max, task)
    }

    /// The shared core's sizing vectors, with Android's splash colours.
    pub mod vectors {
        pub use dsx_window::compositor::window_sizing::vectors::*;

        /// The colours beside a frame, with Android's splash backgrounds.
        pub fn fills() -> Vec<FillCase> {
            dsx_window::compositor::window_sizing::vectors::fills(&crate::DISPLAY_MODEL)
        }
    }
}

/// What a task window shows before its app's first frame (the shared core's), in Android's
/// colours and at its icon size ([`crate::DISPLAY_MODEL`]).
pub mod splash {
    pub use dsx_window::compositor::splash::*;

    use crate::DISPLAY_MODEL;

    /// The splash background for the user's theme, as Android uses it, as `0xAARRGGBB`.
    pub fn background(dark: bool) -> u32 {
        dsx_window::compositor::splash::background(&DISPLAY_MODEL, dark)
    }

    /// The edge of the splash icon in a window of `view` client pixels on a monitor of `dpi`,
    /// from an image `source` pixels on its shorter side, at Android's icon size.
    pub fn icon_edge(view: (u32, u32), dpi: u32, source: u32) -> u32 {
        dsx_window::compositor::splash::icon_edge(&DISPLAY_MODEL, view, dpi, source)
    }
}

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use dsa_transport::Connection;

/// The number of the graphics command streams, which the hosts' own sockets are named by.
pub const GRAPHICS_COMMAND_PORT: u32 = 5566;

/// The number of the graphics process pipes.
pub const GRAPHICS_PROCESS_PIPE_PORT: u32 = 5567;

/// The kind of graphics stream received from the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphicsStreamKind {
    /// Command stream for OpenGL ES and Vulkan commands (port 5566).
    Command,
    /// Process pipe for buffer sharing and protocol synchronisation (port 5567).
    ProcessPipe,
}

impl GraphicsStreamKind {
    /// Returns the number of this stream kind.
    pub const fn port(&self) -> u32 {
        match self {
            GraphicsStreamKind::Command => GRAPHICS_COMMAND_PORT,
            GraphicsStreamKind::ProcessPipe => GRAPHICS_PROCESS_PIPE_PORT,
        }
    }
}

/// The platform-neutral interface for rendering or handling guest graphics streams.
pub trait GraphicsRenderer: Send + Sync + 'static {
    /// Serves an accepted graphics connection of the given kind until the peer disconnects
    /// or an error occurs.
    fn serve_stream(
        &self,
        kind: GraphicsStreamKind,
        connection: Box<dyn Connection>,
    ) -> Result<(), String>;
}

/// The shared core's renderer draws Android's streams.
impl<R: dsx_renderer::GraphicsRenderer> GraphicsRenderer for R {
    fn serve_stream(
        &self,
        kind: GraphicsStreamKind,
        connection: Box<dyn Connection>,
    ) -> Result<(), String> {
        dsx_renderer::GraphicsRenderer::serve_stream(self, kind.into(), connection)
    }
}

/// A fake renderer for testing that records accepted streams.
#[derive(Default)]
pub struct FakeRenderer {
    command_streams: AtomicUsize,
    process_pipe_streams: AtomicUsize,
    active_streams: AtomicUsize,
    record: Mutex<Vec<GraphicsStreamKind>>,
    /// Rung after each stream it served is recorded ([`FakeRenderer::ring_when_served`]).
    served: crate::queue::Bells,
}

impl FakeRenderer {
    pub fn new() -> FakeRenderer {
        FakeRenderer::default()
    }

    /// Rings `bell` after each stream it serves is counted and recorded, so a test waits for
    /// a stream rather than looking again on a timer.
    pub fn ring_when_served(&self, bell: &crate::queue::Bell) {
        self.served.add(bell.clone());
    }

    /// The number of command stream connections served.
    pub fn command_stream_count(&self) -> usize {
        self.command_streams.load(Ordering::Relaxed)
    }

    /// The number of process pipe connections served.
    pub fn process_pipe_stream_count(&self) -> usize {
        self.process_pipe_streams.load(Ordering::Relaxed)
    }

    /// The total number of accepted streams recorded in order of arrival.
    pub fn recorded_streams(&self) -> Vec<GraphicsStreamKind> {
        self.record
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The current number of active streams.
    pub fn active_stream_count(&self) -> usize {
        self.active_streams.load(Ordering::Relaxed)
    }
}

impl GraphicsRenderer for FakeRenderer {
    fn serve_stream(
        &self,
        kind: GraphicsStreamKind,
        _connection: Box<dyn Connection>,
    ) -> Result<(), String> {
        match kind {
            GraphicsStreamKind::Command => {
                self.command_streams.fetch_add(1, Ordering::Relaxed);
            }
            GraphicsStreamKind::ProcessPipe => {
                self.process_pipe_streams.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.active_streams.fetch_add(1, Ordering::Relaxed);
        self.record
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(kind);
        self.active_streams.fetch_sub(1, Ordering::Relaxed);
        self.served.ring();
        Ok(())
    }
}

/// Bookkeeping for active and total graphics streams.
#[derive(Debug, Default)]
pub struct StreamTracker {
    command_active: AtomicUsize,
    command_total: AtomicUsize,
    process_pipe_active: AtomicUsize,
    process_pipe_total: AtomicUsize,
}

impl StreamTracker {
    pub fn new() -> StreamTracker {
        StreamTracker::default()
    }

    /// Increments counts when a stream connects and returns an active stream guard.
    pub fn stream_started(&self, kind: GraphicsStreamKind) {
        match kind {
            GraphicsStreamKind::Command => {
                self.command_active.fetch_add(1, Ordering::Relaxed);
                self.command_total.fetch_add(1, Ordering::Relaxed);
            }
            GraphicsStreamKind::ProcessPipe => {
                self.process_pipe_active.fetch_add(1, Ordering::Relaxed);
                self.process_pipe_total.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Decrements the active count when a stream closes.
    pub fn stream_ended(&self, kind: GraphicsStreamKind) {
        match kind {
            GraphicsStreamKind::Command => {
                self.command_active.fetch_sub(1, Ordering::Relaxed);
            }
            GraphicsStreamKind::ProcessPipe => {
                self.process_pipe_active.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    pub fn command_active(&self) -> usize {
        self.command_active.load(Ordering::Relaxed)
    }

    pub fn command_total(&self) -> usize {
        self.command_total.load(Ordering::Relaxed)
    }

    pub fn process_pipe_active(&self) -> usize {
        self.process_pipe_active.load(Ordering::Relaxed)
    }

    pub fn process_pipe_total(&self) -> usize {
        self.process_pipe_total.load(Ordering::Relaxed)
    }

    pub fn total_active(&self) -> usize {
        self.command_active() + self.process_pipe_active()
    }
}

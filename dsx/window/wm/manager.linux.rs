//! The shared window manager on a Wayland desktop: the desktop's toplevels are the windows of
//! [`OwnWindowsPlatform`], and what the desktop says goes to the manager or, when it is not the
//! window manager's, back to the subsystem ([`ForSide`]). The subsystem's loop waits on the
//! desktop, hands each of its events to [`desktop_event`], calls
//! [`Manager::after_wake`](crate::compositor::window_manager::Manager::after_wake) and shows the
//! renderer's frames with [`present`].

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use crate::compositor::caption::CaptionBand;
use crate::compositor::resize_queue::DrawnFrames;
use crate::compositor::task_frames::{GpuFrame, GpuImage, Shown};
use crate::compositor::task_windows::WindowChange;
use crate::compositor::wayland::{Desktop, Event};
use crate::compositor::window_hosts::HostedApp;
use crate::compositor::window_manager::ManagerEvent;
use crate::compositor::window_monitor::{DesktopMonitor, MonitorScreen};
use crate::input::InputEvent;
use crate::tasks::AppLook;

use super::own_windows::{frame_target, report, OwnManager, OwnWindows, OwnWindowsPlatform};

/// The window manager's platform on a Wayland desktop.
pub type WaylandPlatform<A, P> = OwnWindowsPlatform<Desktop, A, P>;

/// The window manager on a Wayland desktop.
pub type WaylandManager<A, P> = OwnManager<Desktop, A, P>;

impl<A: AppLook> OwnWindows<A> for Desktop {
    fn change(&mut self, change: &WindowChange) {
        self.state.change(change);
    }

    fn dpi(&self, window: i32) -> Option<u32> {
        self.state
            .windows
            .get(&window)
            .map(|window| window.model.dpi())
    }

    fn has_window(&self, window: i32) -> bool {
        self.state.windows.contains_key(&window)
    }

    fn set_app(&mut self, app: &A) {
        self.state.set_app(app);
    }

    /// Each output, at the DPI of its scale. Which one is the main output a Wayland client is
    /// not told, and none is needed: a window's monitor is not known before it opens.
    fn monitors(&self) -> Vec<DesktopMonitor> {
        self.state.output_monitors()
    }

    fn caption_band_at(&self, dpi: u32) -> CaptionBand {
        // A desktop app's window is expected to have none of this process's where the desktop
        // draws title bars; one that gets one all the same says so as it opens.
        if self.state.desktop_draws_bars() {
            return CaptionBand::default();
        }
        crate::compositor::toplevel::caption_band_at(
            crate::compositor::wayland::desktop_names().model,
            dpi,
        )
    }

    /// The desktop places a new window, and a client hears which output it is on only once it
    /// is shown.
    fn knows_opening_monitor(&self) -> bool {
        false
    }
}

/// What the desktop said that is the subsystem's rather than the window manager's.
#[derive(Debug)]
pub enum ForSide {
    /// Input for the guest, for the task the window shows now.
    Input(InputEvent),
    /// The desktop's clipboard has this text or image.
    HostClipboard(dsx_hal::clipboard::Clip),
    /// Where the monitors are, for a guest whose apps are told.
    Screens(Vec<MonitorScreen>),
    /// An app may draw in its image again.
    BufferReleased { display_id: u32, slot: u32 },
    /// Files were dropped on a task's window.
    Dropped {
        task_id: i32,
        package: String,
        paths: Vec<PathBuf>,
    },
    /// A press left a task's window, for the task the window shows now, maybe carrying an
    /// app's drag.
    DragOut {
        out: crate::drag::DragOut,
        serial: u32,
    },
}

/// Takes one of the desktop's events: a window's report and a change of the outputs go to the
/// manager, input on the desktop's own surfaces to them, and the rest back to the subsystem,
/// with input and drags naming the task the window shows now. A window that waits for its
/// app's next task after a GPU reset sends nothing to the guest.
pub fn desktop_event<A: HostedApp, P>(
    manager: &mut WaylandManager<A, P>,
    event: Event,
) -> Option<ForSide> {
    match event {
        Event::Report(from) => {
            report(manager, from);
            None
        }
        // The title bar band a window shows on each output, by its density, is read again.
        Event::Outputs(_) => {
            manager.handle(ManagerEvent::MonitorsChanged);
            None
        }
        Event::Input(input) => {
            let task_id = manager.task_of(input.task_id())?;
            Some(ForSide::Input(input.for_task(task_id)))
        }
        Event::DragOut { mut out, serial } => {
            out.task_id = manager.task_of(out.task_id)?;
            Some(ForSide::DragOut { out, serial })
        }
        Event::PipInput { task_id, input } => {
            desktop(manager).state.pointer_input(task_id, input);
            None
        }
        Event::X11Menu(input) => {
            desktop(manager).state.x11_menu_input(input);
            None
        }
        Event::X11Widget { widget_id, input } => {
            desktop(manager).state.x11_widget_input(widget_id, input);
            None
        }
        Event::Screens(screens) => Some(ForSide::Screens(screens)),
        Event::BufferReleased { display_id, slot } => {
            Some(ForSide::BufferReleased { display_id, slot })
        }
        Event::FilesListed(listed) => {
            desktop(manager).state.files_listed(listed);
            None
        }
        Event::Dark(dark) => {
            desktop(manager).state.set_dark(dark);
            None
        }
        Event::HostClipboard(clip) => Some(ForSide::HostClipboard(clip)),
        Event::Dropped {
            task_id,
            package,
            paths,
        } => Some(ForSide::Dropped {
            task_id,
            package,
            paths,
        }),
    }
}

/// Shows the renderer's newest frames: its new GPU images become the desktop's buffers, and
/// each display's frame goes to the window that shows its task, as the manager routes it. The
/// task has drawn that size, so the next size of a drag may go to it (`drawn`).
pub fn present<A: HostedApp, P>(
    manager: &mut WaylandManager<A, P>,
    frames: BTreeMap<u32, Shown>,
    images: Vec<(GpuImage, OwnedFd)>,
    drawn: &DrawnFrames,
) {
    for (image, fd) in images {
        desktop(manager).state.add_gpu_image(image, fd);
    }
    for (display_id, frame) in frames {
        let Some((window, task_id)) = frame_target(manager, display_id) else {
            continue;
        };
        let size = match &frame {
            Shown::Pixels(frame) => (frame.width, frame.height),
            Shown::Gpu(frame) => (frame.width, frame.height),
        };
        drawn.frame_drawn(task_id, size);
        let state = &mut desktop(manager).state;
        state.frame_for_pictures(window, display_id, &frame);
        match frame {
            Shown::Pixels(frame) => state.present(window, frame),
            Shown::Gpu(frame) => state.present_gpu(window, display_id, frame),
        }
    }
    desktop(manager).state.draw_waiting();
}

/// Shows a frame an app drew in an image of its own
/// ([`State::add_app_image`](crate::compositor::wayland::State::add_app_image)), as it comes:
/// the app sends each one once, and waits for the image.
pub fn present_app<A: HostedApp, P>(
    manager: &mut WaylandManager<A, P>,
    display_id: u32,
    frame: GpuFrame,
    drawn: &DrawnFrames,
) {
    let Some((window, task_id)) = frame_target(manager, display_id) else {
        desktop(manager).state.pass_over(display_id, frame);
        return;
    };
    let state = &mut desktop(manager).state;
    // The task is as high as its window: its app's frame and the title bar above it.
    let above = state.rows_above_frame(window);
    drawn.frame_drawn(task_id, (frame.width, frame.height.saturating_add(above)));
    state.present_gpu(window, display_id, frame);
}

/// The desktop the manager's windows are on.
pub fn desktop<A: HostedApp, P>(manager: &mut WaylandManager<A, P>) -> &mut Desktop {
    manager.platform_mut().windows_mut()
}

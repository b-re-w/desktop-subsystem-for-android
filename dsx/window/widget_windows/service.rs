//! The widget windows and the service: what the window manager asks of the windows and what
//! they report back.

use std::sync::Arc;

use dsx_protocol::host_api::types::PointerAction;
use dsx_protocol::queue::Bell;

use super::geometry::{guest_density, placement_for, ScreenRect};
use crate::compositor::display_model::DisplayModel;
use crate::widgets::{Placement, Widget, WidgetEvent, WidgetFrame};

/// Where the watch writes what it has to say: the window manager's log.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// What the window manager asks of the widget windows.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowCommand {
    /// Open the widget's window, or move it to its placement.
    Place(Widget),
    /// Show what the widget shows now.
    Frame(WidgetFrame),
    /// Close the widget's window.
    Remove(i32),
}

/// What the widget windows report to the window manager.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowReport {
    /// The window is at `placement`, `width` by `height` pixels on a monitor where the guest
    /// draws at `density_dpi` ([`guest_density`](super::geometry::guest_density)).
    Placed {
        widget_id: i32,
        placement: Placement,
        width: u32,
        height: u32,
        density_dpi: u32,
    },
    /// Pointer input in the widget, in its frame's pixels.
    Pointer {
        widget_id: i32,
        action: PointerAction,
        x: f32,
        y: f32,
    },
    /// The user chose Remove in the window's menu.
    Remove { widget_id: i32 },
    /// The user chose Widget settings in the window's menu: the widget's setup opens again.
    Reconfigure { widget_id: i32 },
    /// The user changed the widget's stack: switched it, dropped the widget on another, or
    /// chose a change in its edit menu. The service keeps the stacks and tells every window
    /// whose widget it moved.
    Stack {
        widget_id: i32,
        change: crate::widget_stacks::StackChange,
    },
}

/// What a widget window reports when its widget `widget_id` sits at `widget` on the screen
/// (left, top, right and bottom; its own rectangle, without the room of an edit) on a monitor
/// of `dpi`: where it is and how large, in pixels and in dp at the guest's density there. The
/// service keeps it and tells the guest, which draws the widget at that size.
/// The guest's sizes are those of `model`.
pub fn placed_report_for(
    model: &DisplayModel,
    widget_id: i32,
    widget: ScreenRect,
    dpi: u32,
) -> WindowReport {
    let (width, height) = ((widget.2 - widget.0).max(1), (widget.3 - widget.1).max(1));
    WindowReport::Placed {
        widget_id,
        placement: placement_for(model, widget.0, widget.1, width, height, dpi),
        width: width as u32,
        height: height as u32,
        density_dpi: guest_density(model, dpi),
    }
}

/// The widget windows, as the watch drives them: a window manager's are windows on a thread
/// of their own; a test's records what it is asked.
pub trait WidgetWindows {
    fn command(&mut self, command: WindowCommand);
    /// What the windows reported since the last call.
    fn reports(&mut self) -> Vec<WindowReport>;
    /// Rings `bell` for each report from now on, so the watch sleeps until one comes.
    fn ring_on_reports(&mut self, bell: &Bell);
}

/// The command a change to the widgets is for the windows.
pub fn command_of(event: WidgetEvent) -> Option<WindowCommand> {
    match event {
        WidgetEvent::Placed(widget) => Some(WindowCommand::Place(widget)),
        WidgetEvent::Frame(frame) => Some(WindowCommand::Frame(frame)),
        WidgetEvent::Removed { widget_id } => Some(WindowCommand::Remove(widget_id)),
        WidgetEvent::Listed(_) => None,
    }
}

/// Moves still to send are dropped when a newer one of the same widget follows, so a slow
/// service never makes a drag lag behind.
pub fn coalesce(reports: Vec<WindowReport>) -> Vec<WindowReport> {
    let mut out: Vec<WindowReport> = Vec::with_capacity(reports.len());
    for report in reports {
        if let WindowReport::Pointer {
            widget_id,
            action: PointerAction::Move,
            ..
        } = &report
        {
            if let Some(WindowReport::Pointer {
                widget_id: last,
                action: PointerAction::Move,
                ..
            }) = out.last()
            {
                if last == widget_id {
                    out.pop();
                }
            }
        }
        out.push(report);
    }
    out
}

/// The widget windows on the far side of two channels: the watch sends commands into one and
/// takes reports out of the other, and `wake` tells the windows' thread that a command waits.
/// The Linux and macOS window managers run their widget windows on their main thread so.
pub struct ChannelWidgetWindows {
    pub commands: std::sync::mpsc::Sender<WindowCommand>,
    pub reports: dsx_protocol::queue::Receiver<WindowReport>,
    pub wake: Box<dyn Fn() + Send>,
}

impl WidgetWindows for ChannelWidgetWindows {
    fn ring_on_reports(&mut self, bell: &Bell) {
        self.reports.ring(bell);
    }

    fn command(&mut self, command: WindowCommand) {
        if self.commands.send(command).is_ok() {
            (self.wake)();
        }
    }

    fn reports(&mut self) -> Vec<WindowReport> {
        self.reports.try_iter().collect()
    }
}

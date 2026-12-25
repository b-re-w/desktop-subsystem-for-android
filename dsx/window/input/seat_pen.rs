//! A pen on a Wayland desktop: what `zwp_tablet_tool_v2` says between two of its frames, as one
//! contact for the guest.

use std::sync::atomic::{AtomicBool, Ordering};

use super::seat_pointer::evdev_button;
use super::{buttons, ContactPhase, PointerTool};

/// One of the desktop's tools, a pen's tip or its eraser. The desktop says which when it tells of
/// the tool, once, and may tell of the other before this one is used.
#[derive(Debug, Default)]
pub struct PenTool {
    eraser: AtomicBool,
}

impl PenTool {
    /// `zwp_tablet_tool_v2.type`.
    pub fn is_eraser(&self, eraser: bool) {
        self.eraser.store(eraser, Ordering::Relaxed);
    }
}

/// A pen's state, which the tool's events change and its `frame` reads.
#[derive(Debug, Default)]
pub struct Pen {
    /// On its surface, in logical units.
    pub position: (f64, f64),
    /// From 0 to 1; `None` for a pen that does not measure it.
    pub pressure: Option<f32>,
    pub down: bool,
    /// It went away from the surface.
    pub left: bool,
    pub eraser: bool,
    /// Degrees from upright, (toward the right, toward the user).
    pub tilt: (f32, f32),
    buttons: u32,
    was_down: bool,
}

/// What a frame says of the pen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenFrame {
    pub phase: ContactPhase,
    pub tool: PointerTool,
    pub position: (f64, f64),
    pub pressure: Option<f32>,
    /// The barrel's ([`buttons`]).
    pub buttons: u32,
    pub tilt: (f32, f32),
    pub down: bool,
    /// Whether it was down in the frame before.
    pub was_down: bool,
    /// Nothing more comes of it on this surface.
    pub left: bool,
}

impl Pen {
    /// `tool` came near the surface: what follows is of it.
    pub fn comes_with(&mut self, tool: &PenTool) {
        self.left = false;
        self.eraser = tool.eraser.load(Ordering::Relaxed);
    }

    /// `zwp_tablet_tool_v2.pressure`, of 0 to 65535.
    pub fn pressed_with(&mut self, pressure: u32) {
        self.pressure = Some(pressure as f32 / 65535.0);
    }

    /// A button of the barrel, by its evdev code.
    pub fn button(&mut self, code: u32, down: bool) {
        let bit = match code {
            evdev_button::STYLUS => buttons::STYLUS_PRIMARY,
            evdev_button::STYLUS2 => buttons::STYLUS_SECONDARY,
            _ => 0,
        };
        if down {
            self.buttons |= bit;
        } else {
            self.buttons &= !bit;
        }
    }

    /// The tool's frame: what came since the last one is one contact.
    pub fn frame(&mut self) -> PenFrame {
        let was_down = std::mem::replace(&mut self.was_down, self.down);
        let left = std::mem::take(&mut self.left);
        PenFrame {
            phase: if left {
                ContactPhase::HoverExit
            } else if self.down && !was_down {
                ContactPhase::Down
            } else if self.down {
                ContactPhase::Move
            } else if was_down {
                ContactPhase::Up
            } else {
                ContactPhase::Hover
            },
            tool: if self.eraser {
                PointerTool::Eraser
            } else {
                PointerTool::Pen
            },
            position: self.position,
            pressure: self.pressure,
            buttons: self.buttons,
            tilt: self.tilt,
            down: self.down,
            was_down,
            left,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr5_a_pen_and_its_eraser_are_told_apart_when_both_are_there() {
        let (tip, eraser) = (PenTool::default(), PenTool::default());
        // The desktop tells of both before either is used.
        tip.is_eraser(false);
        eraser.is_eraser(true);
        let mut pen = Pen::default();
        for (tool, is) in [
            (&tip, PointerTool::Pen),
            (&eraser, PointerTool::Eraser),
            (&tip, PointerTool::Pen),
        ] {
            pen.comes_with(tool);
            assert_eq!(pen.frame().tool, is);
            pen.left = true;
            assert_eq!(pen.frame().tool, is);
        }
    }

    #[test]
    fn lfr5_a_pens_frames_are_one_contact() {
        let mut pen = Pen::default();
        assert_eq!(pen.frame().phase, ContactPhase::Hover);
        pen.down = true;
        pen.pressed_with(65535);
        pen.button(evdev_button::STYLUS, true);
        let frame = pen.frame();
        assert_eq!((frame.phase, frame.was_down), (ContactPhase::Down, false));
        assert_eq!(frame.pressure, Some(1.0));
        assert_eq!(frame.buttons, buttons::STYLUS_PRIMARY);
        assert_eq!(pen.frame().phase, ContactPhase::Move);
        pen.down = false;
        pen.button(evdev_button::STYLUS, false);
        assert_eq!(pen.frame().phase, ContactPhase::Up);
        pen.left = true;
        let frame = pen.frame();
        assert_eq!((frame.phase, frame.left), (ContactPhase::HoverExit, true));
        assert_eq!(pen.frame().phase, ContactPhase::Hover);
    }
}

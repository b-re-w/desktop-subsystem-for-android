//! Who draws the frame of a desktop app's window: the app, the desktop, or this process.
//!
//! The desktop is asked to draw the title bar of an app that draws none, as it does for its own
//! apps, and to leave one that does alone. Only where the desktop leaves it to the client does the
//! window draw the bar, above what the app drew and never over it. The windows of a guest that
//! shows its apps as tasks always draw their own, over the app's top inset, and none of this is
//! theirs.
//!
//! The user sizes the window by its edges where the desktop gives none for it.

use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::{
    self, Mode, ZxdgToplevelDecorationV1,
};

use super::{State, Window};
use crate::compositor::caption::{BandSample, CaptionHit, DARK_SURFACE, LIGHT_SURFACE};
use crate::compositor::window_mode::WindowMode;
use crate::input::seat_pointer::{kept_to_corners, window_edge, window_hit, WindowHit};
use crate::window_words::OwnFrame;

/// What the desktop draws of a window's frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DesktopFrame {
    /// Nothing: it said so, or has no way to be asked.
    None,
    /// It was asked and has not answered: it is taken to draw what it was asked for.
    Asked,
    /// The title bar and the edges.
    Whole,
}

/// The mode the desktop is asked for, for a window whose app draws its own frame or not.
fn asked_mode(app_draws: bool) -> Mode {
    if app_draws {
        Mode::ClientSide
    } else {
        Mode::ServerSide
    }
}

/// The colour of the title bar of an app that says none, on a dark desktop or a light one.
pub(crate) fn plain_band(dark: bool) -> BandSample {
    let (surface, luminance) = if dark {
        (DARK_SURFACE, 0)
    } else {
        (LIGHT_SURFACE, 1000)
    };
    BandSample {
        fill: Some(surface),
        band: Some(surface),
        luminance: Some(luminance),
        range: None,
    }
}

impl Window {
    /// Whether this process draws the title bar.
    fn draws_bar(&self) -> bool {
        self.own_frame.is_none() && self.desktop_frame == DesktopFrame::None
    }

    /// Whether the user may take hold of the window's edges, and only this process gives them.
    fn has_own_edges(&self) -> bool {
        let states = &self.model.states;
        self.model.desktop_app
            && self.overlay.is_none()
            && self.desktop_frame == DesktopFrame::None
            && self.model.resizable
            && !states.maximized
            && !states.fullscreen
            && self.model.mode.effective() == WindowMode::Normal
    }

    /// Where a press at (`x`, `y`) pixels of the window lands.
    pub(crate) fn hit(&self, (x, y): (f64, f64)) -> WindowHit {
        if self.has_own_edges() {
            let (width, height) = self.model.shown;
            let scale = self.model.scale_factor();
            let size = (f64::from(width) / scale, f64::from(height) / scale);
            if let Some(edge) = window_edge(size, (x / scale, y / scale)) {
                return WindowHit::Resize(edge);
            }
        }
        if !self.model.has_caption() {
            return WindowHit::Caption(CaptionHit::Client);
        }
        let layout = self.model.caption_layout();
        kept_to_corners(
            window_hit(
                &layout,
                self.model.shown,
                layout.resize_border,
                x as i32,
                y as i32,
                &self.title_bar,
            ),
            self.model.aspect,
        )
    }
}

impl State {
    /// Whether a new window of a desktop app is to expect its title bar from the desktop.
    pub(crate) fn desktop_draws_bars(&self) -> bool {
        super::desktop_names().guest_model.follows_windows && self.decorations.is_some()
    }

    /// The app draws the whole of its window, or leaves its title bar to the host.
    pub(crate) fn own_frame(&mut self, task_id: i32, own: Option<OwnFrame>) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        window.own_frame = own;
        if let Some(decoration) = &window.decoration {
            decoration.set_mode(asked_mode(own.is_some()));
        }
        self.framed_anew(task_id);
    }

    /// Something of who draws the window's frame changed.
    fn framed_anew(&mut self, task_id: i32) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let draws = window.draws_bar();
        if std::mem::replace(&mut window.model.own_bar, draws) == draws {
            return;
        }
        // One the desktop has not shaped yet says its title bar as it does.
        if window.dpi_told {
            self.after_mode(task_id);
        }
    }

    /// The user has a dark desktop now, or a light one: the title bars follow it.
    pub fn set_dark(&mut self, dark: bool) {
        if std::mem::replace(&mut self.dark, dark) == dark {
            return;
        }
        let shown: Vec<i32> = self.windows.keys().copied().collect();
        for task_id in shown {
            self.redraw(task_id);
        }
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, i32> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        task_id: &i32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let zxdg_toplevel_decoration_v1::Event::Configure {
            mode: WEnum::Value(mode),
        } = event
        else {
            return;
        };
        // The window of a guest that shows tasks draws its own title bar whatever the answer.
        let Some(window) = (state.windows.get_mut(task_id)).filter(|w| w.model.desktop_app) else {
            return;
        };
        window.desktop_frame = if mode == Mode::ServerSide {
            DesktopFrame::Whole
        } else {
            DesktopFrame::None
        };
        state.framed_anew(*task_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::caption::{shown_tone, CaptionTone};
    use crate::compositor::drawn_title_bar::TitleBar;

    #[test]
    fn lfr4_the_desktop_draws_the_title_bar_of_an_app_that_draws_none() {
        assert_eq!(asked_mode(false), Mode::ServerSide);
        assert_eq!(asked_mode(true), Mode::ClientSide);
    }

    #[test]
    fn lfr4_a_drawn_title_bar_follows_the_desktops_light_or_dark() {
        let mut bar = TitleBar::default();
        bar.set_below(true);
        // The user changes it while the window is open, and back.
        for (dark, surface, tone) in [
            (false, LIGHT_SURFACE, CaptionTone::DarkGlyphs),
            (true, DARK_SURFACE, CaptionTone::LightGlyphs),
            (false, LIGHT_SURFACE, CaptionTone::DarkGlyphs),
        ] {
            let sample = bar.band_sample(plain_band(dark), None);
            assert_eq!(sample.fill, Some(surface));
            assert_eq!(shown_tone(None, sample, false, None), Some(tone));
        }
    }
}

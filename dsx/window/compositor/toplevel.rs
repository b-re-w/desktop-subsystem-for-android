//! One task window's state as the desktop sees it, with no Wayland in it.
//!
//! The compositor proposes sizes and states (`xdg_toplevel.configure`); the window turns them
//! into what the window rules want to hear (resized, dragging, focused, shown), in the guest's
//! pixels. The window never stretches a frame: it takes the size of the frame it shows, so a
//! proposed size only becomes the window's size once the task has drawn a frame of it, as on
//! Windows. Sizes on the wire are in the desktop's logical units, which the output's scale
//! turns into pixels.
//!
//! A window the desktop maximises, tiles or makes full screen is the other case: it takes the
//! size the desktop gave it at once, as on Windows and macOS, and shows its last frame in it
//! until the task's frame of that size comes. Where the frame goes is decided by the rule every
//! host uses ([`FrameFollow`]). A compositor may end the connection of a client whose maximised
//! window is not the size it gave, or whose full screen window is larger.

use crate::compositor::caption::{
    scaled, window_band, AppTitleBar, BandSample, CaptionBand, CaptionLayout,
};
use crate::compositor::display_model::DisplayModel;
use crate::compositor::frame_follow::FrameFollow;
use crate::compositor::grown_window::{in_place_fill, Area, InPlaceFrame, ScreenRect};
use crate::compositor::window_mode::{
    caption_revealed, EdgeSwipe, ModeState, SwipeStep, WindowMode,
};
use crate::compositor::window_sizing::{
    shown_frame_placement, size_is_held, to_task_length, uncovered_fill, window_size_of,
    FramePlacement, SizeProposal, BASE_DPI,
};
use crate::ime::ImeCursor;
use crate::input::WindowGeometry;
use crate::input::WindowInput;

/// The title bar's height at 100%, in pixels: the height of a caption with its top border
/// on Windows 11, so the apps lay out the same on both hosts.
pub const CAPTION_AT_100: u32 = 32;

/// How deep the resize edges a window draws itself are, at 100%.
pub const RESIZE_BORDER_AT_100: u32 = 6;

/// A scale of 1, in the 120ths a scale is counted in.
const WHOLE: u32 = 120;

/// The states `xdg_toplevel.configure` carries that the window rules use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct States {
    pub maximized: bool,
    pub fullscreen: bool,
    /// The desktop put the window against an edge of its monitor (a snap): its size is the
    /// place's.
    pub tiled: bool,
    pub resizing: bool,
    pub activated: bool,
    /// The window is not shown at all (minimized, or on another workspace).
    pub suspended: bool,
}

impl States {
    /// Whether the window keeps the size the desktop gives it in this state, by the rule every
    /// host uses ([`size_is_held`]). A tiled window the user drags an edge of does not.
    fn held(&self) -> bool {
        size_is_held(SizeProposal {
            maximized: self.maximized,
            fills_monitor: self.fullscreen,
            user_sizing: self.resizing,
            host_sizing: false,
            off_normal_size: self.tiled,
        })
    }
}

/// The size the desktop gave a window that keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Given {
    /// In logical units, as the desktop said it: another scale makes other pixels of it.
    logical: (i32, i32),
    /// Whether a window that keeps its shape takes only the largest size of its ratio inside
    /// it. The desktop leaves that to a tiled window, and not to a maximised one.
    fits: bool,
}

/// Where a window shows a frame of its task, and what it shows beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLayout {
    /// The window's size, in pixels.
    pub view: (u32, u32),
    /// Where the whole frame is. It may reach past the window's right and bottom edges.
    pub placement: FramePlacement,
    /// The part of the window that shows the frame.
    pub visible: Area,
    /// Whether the window grew or shrank and still waits for the frame of its new size.
    waits: bool,
}

impl FrameLayout {
    /// Whether the frame covers the whole window.
    pub fn covers(&self) -> bool {
        self.visible.origin == (0, 0) && self.visible.size == self.view
    }

    /// The colour (`0xAARRGGBB`, opaque) of the window beside the frame, by the rule every host
    /// uses: the app's from its frame (`sample`), or the one its title bar shows while the
    /// window waits for a frame of its size, else the guest's window colour for the theme.
    pub fn fill(
        &self,
        sample: BandSample,
        title_bar: Option<u32>,
        theme: impl FnOnce() -> u32,
    ) -> u32 {
        let colour = if self.waits {
            in_place_fill(false, sample.band, sample.fill, title_bar, None, theme)
        } else {
            uncovered_fill(false, sample.band, sample.fill, None, theme)
        };
        // Only a window that is meant to be seen through has none.
        colour.unwrap_or(0xFF00_0000)
    }
}

/// What a configure means to the window rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reported {
    /// The user (or the desktop) gave the window this client size, in pixels.
    Resized { width: u32, height: u32 },
    /// The user started dragging the window's edge, or let go.
    Dragging(bool),
    /// The window became the active one, or stopped being it.
    Focus(bool),
    /// The window was hidden, or shown again.
    Shown(bool),
    /// The window keeps the size the compositor gives it (maximised, tiled or full screen), or
    /// stopped keeping it.
    Held(bool),
}

/// One task window.
#[derive(Debug, Clone)]
pub struct Toplevel {
    /// The guest's display numbers, which the title bar's band of an app that draws its own
    /// is measured with.
    pub model: &'static DisplayModel,
    pub task_id: i32,
    pub package: String,
    pub title: String,
    /// The scale the window has on its output, in 120ths, as the desktop counts it: 120 when
    /// one logical unit is one pixel.
    scale_120: u32,
    /// The window's size now, in pixels: its frame's, or the one the desktop gave it.
    pub shown: (u32, u32),
    /// The task's size in the guest, which pointer input is measured in.
    pub task: (u32, u32),
    /// How large the window shows each of the task's pixels (window pixels per task pixels):
    /// 1:1 unless the task keeps its density on a monitor of another scale.
    pub frame_scale: (u32, u32),
    pub max: Option<(u32, u32)>,
    pub min: Option<(u32, u32)>,
    pub mode: ModeState,
    pub resizable: bool,
    /// The shape the window keeps while its app cannot be resized ([`crate::compositor::aspect`]):
    /// it then resizes only from its corners and takes the size of its ratio inside any size
    /// the desktop proposes.
    pub aspect: Option<crate::compositor::aspect::Aspect>,
    pub states: States,
    /// The last size the desktop proposed, in pixels.
    proposed: Option<(u32, u32)>,
    /// The size the last configure gives the window to keep, and that of the configure it last
    /// acknowledged ([`Self::acknowledged`]), which the desktop holds its next frame to.
    given: Option<Given>,
    kept: Option<Given>,
    /// Whether the window was restored and still waits for the task's frame of its size.
    restoring: bool,
    /// The window's size while the desktop gives it none: what it goes back to.
    normal: (u32, u32),
    /// The rule of where the window shows its frames while it keeps a size.
    follow: FrameFollow,
    /// The last frame, in the task's pixels, and where the window shows it.
    frame: Option<(u32, u32)>,
    layout: Option<FrameLayout>,
    /// The title bar height last told to the guest.
    caption_told: Option<CaptionBand>,
    /// Whether a full screen window shows its title bar now: the pointer came to the top edge,
    /// or a touch was dragged down from it.
    revealed: bool,
    /// Whether a touch dragged down from the top edge brought the title bar out, which keeps
    /// it out wherever the pointer goes until a press in the app, as Alt holds it on the
    /// other hosts.
    held: bool,
    /// Recognises a touch or pen dragged down from the top edge of the full screen window.
    edge_swipe: EdgeSwipe,
    /// What the app does with the band: whether it draws its own title bar, which sets the
    /// band's height, and whether it has the title bar contract forced, which leaves out the
    /// icon's cell ([`CaptionLayout::for_app`]).
    pub app: AppTitleBar,
    /// Whether it is the window of a desktop app, whose pixels are all the app's: the title bar
    /// stands above them, and a full screen window shows none.
    pub desktop_app: bool,
    /// Whether this process draws the title bar, and neither the app nor the desktop.
    pub own_bar: bool,
}

impl Toplevel {
    pub fn new(
        model: &'static DisplayModel,
        task_id: i32,
        package: &str,
        title: &str,
        size: (u32, u32),
    ) -> Toplevel {
        Toplevel {
            model,
            task_id,
            package: package.into(),
            title: title.into(),
            scale_120: WHOLE,
            shown: size,
            task: size,
            frame_scale: (1, 1),
            max: None,
            min: None,
            mode: ModeState::new(),
            resizable: true,
            aspect: None,
            states: States::default(),
            proposed: None,
            given: None,
            kept: None,
            restoring: false,
            normal: size,
            follow: FrameFollow::new(size),
            frame: None,
            layout: None,
            caption_told: None,
            revealed: false,
            held: false,
            edge_swipe: EdgeSwipe::new(),
            app: AppTitleBar::default(),
            desktop_app: false,
            own_bar: true,
        }
    }

    /// The window's DPI: 96 at a scale of 1.
    pub fn dpi(&self) -> u32 {
        (BASE_DPI * self.scale_120 + WHOLE / 2) / WHOLE
    }

    /// The scale in 120ths.
    pub fn scale_120(&self) -> u32 {
        self.scale_120
    }

    /// How many pixels a logical unit is.
    pub fn scale_factor(&self) -> f64 {
        f64::from(self.scale_120) / f64::from(WHOLE)
    }

    /// Whether a logical unit is a whole number of pixels, so a buffer says its scale itself.
    pub fn has_whole_scale(&self) -> bool {
        self.scale_120 % WHOLE == 0
    }

    /// The whole scale that is at least the window's: what a menu of it is drawn at, which the
    /// desktop scales down.
    pub fn whole_scale(&self) -> u32 {
        self.scale_120.div_ceil(WHOLE)
    }

    /// A size in logical units as pixels.
    pub fn to_pixels(&self, (width, height): (i32, i32)) -> (u32, u32) {
        let pixels = |units: i32| {
            let parts = units.max(0) as u64 * u64::from(self.scale_120);
            ((parts + u64::from(WHOLE / 2)) / u64::from(WHOLE)) as u32
        };
        (pixels(width), pixels(height))
    }

    /// A size in pixels as logical units: rounded up at a whole scale, so no pixel is lost, and
    /// to the nearest between two, where a size the desktop gave comes back as it was.
    pub fn to_logical(&self, (width, height): (u32, u32)) -> (i32, i32) {
        let over = if self.has_whole_scale() {
            self.scale_120 - 1
        } else {
            self.scale_120 / 2
        };
        let units = |pixels: u32| {
            let parts = u64::from(pixels) * u64::from(WHOLE) + u64::from(over);
            (parts / u64::from(self.scale_120)) as i32
        };
        (units(width), units(height))
    }

    /// A place in the window in pixels as logical units, the unit it is in.
    pub fn place_to_logical(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let units =
            |pixels: i32| (i64::from(pixels) * i64::from(WHOLE) / i64::from(self.scale_120)) as i32;
        (units(x), units(y))
    }

    /// A point in logical units as pixels of the window.
    pub fn point_to_pixels(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let scale = self.scale_factor();
        (x * scale, y * scale)
    }

    /// Where the window shows its frame while it keeps a size ([`Self::show_frame`]); `None`
    /// while it has its frame's size, and shows it from its top left.
    pub fn placed(&self) -> Option<FrameLayout> {
        self.layout.filter(|_| self.follow.held())
    }

    /// The sizes pointer input is converted between, once its points are the frame's
    /// ([`Self::on_frame`]).
    pub fn geometry(&self) -> WindowGeometry {
        let placement = self.placed().map(|layout| layout.placement);
        WindowGeometry {
            client: placement.map_or(self.shown, |placement| placement.size),
            task: self.task,
            scale: placement.map_or(self.frame_scale, |placement| placement.scale),
        }
    }

    /// A point of the window as a point of the frame in it.
    pub fn on_frame(&self, point: (f64, f64)) -> (f64, f64) {
        match self.placed() {
            Some(layout) => layout.placement.to_frame(point, self.shown),
            None => point,
        }
    }

    /// The editor's cursor where the window shows it; the window rules send it in the window's
    /// pixels at the frame scale.
    pub fn ime_cursor(&self, cursor: ImeCursor) -> ImeCursor {
        match self.placed() {
            Some(layout) => layout.placement.cursor(cursor, self.frame_scale),
            None => cursor,
        }
    }

    /// Whether the window draws its title bar: an ordinary window does; a picture-in-picture
    /// one shows only the app, and a full screen one only while the pointer is at the top edge
    /// ([`Self::pointer_at`]), so its minimize and close stay in reach.
    pub fn has_caption(&self) -> bool {
        match self.mode.effective() {
            WindowMode::Normal => self.own_bar,
            WindowMode::Fullscreen => self.revealed,
            // An app overlay window shows only what its app drew.
            WindowMode::PictureInPicture | WindowMode::Overlay => false,
        }
    }

    /// The window changed mode: a full screen title bar starts hidden again.
    pub fn mode_changed(&mut self) {
        self.revealed = false;
        self.held = false;
    }

    /// Whether the window fills its monitor now.
    pub fn is_full_screen(&self) -> bool {
        self.mode.effective() == WindowMode::Fullscreen
    }

    /// The pointer is at `y` pixels from the window's top, or left it (`None`). Returns
    /// whether a full screen window's title bar came out or went away, so the window draws
    /// again.
    pub fn pointer_at(&mut self, y: Option<f64>) -> bool {
        // A title bar a touch brought out stays until a press in the app.
        if self.held || self.desktop_app {
            return false;
        }
        let now = self.is_full_screen()
            && caption_revealed(
                self.revealed,
                y.map(|y| y.floor() as i32),
                self.band_height(),
                self.dpi(),
            );
        let changed = self.revealed != now;
        self.revealed = now;
        changed
    }

    /// A touch or pen input of the window at `time` milliseconds (the compositor's clock).
    /// Returns what to do with it ([`EdgeSwipe`]) and whether the title bar came out, so the
    /// window draws again: in a full screen window with the bar hidden, a contact dragged
    /// down from the top edge brings it out and is cancelled in the app.
    pub fn touch(&mut self, input: WindowInput, time: u32) -> (SwipeStep, bool) {
        let armed = self.is_full_screen() && !self.revealed && !self.desktop_app;
        let step = self.edge_swipe.input(input, self.dpi(), time, armed);
        let revealed = matches!(step, SwipeStep::Reveal(_));
        if revealed {
            self.revealed = true;
            self.held = true;
        }
        (step, revealed)
    }

    /// The pointer or a touch pressed the app, below the title bar: a title bar a touch
    /// brought out goes. Returns whether it did, so the window draws again.
    pub fn press_in_app(&mut self) -> bool {
        if !self.held {
            return false;
        }
        self.held = false;
        self.revealed = false;
        true
    }

    /// The app starts or stops drawing its own title bar, or has the contract forced on it.
    /// Returns whether the band changed, so the window tells the guest and draws again.
    pub fn set_app(&mut self, app: AppTitleBar) -> bool {
        let app = AppTitleBar {
            forced: app.forced && app.app_drawn,
            ..app
        };
        let changed = self.app != app;
        self.app = app;
        changed
    }

    /// The standard title bar's height in pixels at the window's scale.
    fn standard_height(&self) -> u32 {
        scaled(CAPTION_AT_100, self.dpi())
    }

    /// The band's height whenever the window shows it: the standard title bar's, or the band
    /// of an app that draws its own title bar.
    fn band_height(&self) -> u32 {
        CaptionLayout::new(0, self.standard_height(), self.dpi(), 0)
            .for_app(self.app, self.dpi(), self.model)
            .height
    }

    /// The title bar's height in pixels; 0 when the window has none.
    pub fn caption_height(&self) -> u32 {
        if self.has_caption() {
            self.band_height()
        } else {
            0
        }
    }

    /// The rows of the task's frame the title bar covers: [`Self::caption_height`] in the
    /// task's pixels, as the window shows the frame at its frame scale. A frame read back
    /// (a screenshot, the band's sample) is in the task's pixels, not the window's.
    pub fn caption_rows_in_frame(&self) -> u32 {
        to_task_length(self.caption_height(), self.frame_scale)
    }

    /// The rows of the task's frame the title bar covers whenever the window shows it. The
    /// app's colour is read there for what a frame leaves of a full screen window too.
    pub fn band_rows_in_frame(&self) -> u32 {
        to_task_length(self.band_height(), self.frame_scale)
    }

    /// The rows the title bar stands above a desktop app's frame, in the frame's pixels: the
    /// window is as much higher than what its app draws. The title bar of any other app is over
    /// the frame.
    pub fn rows_above_frame(&self) -> u32 {
        if self.desktop_app {
            self.caption_rows_in_frame()
        } else {
            0
        }
    }

    /// The title bar's layout over the frame shown now. A maximized or full screen window,
    /// or one the user may not resize, has no edges to drag.
    pub fn caption_layout(&self) -> CaptionLayout {
        let fixed = self.states.maximized || self.states.fullscreen || !self.resizable;
        // The edges of a desktop app's window are not its title bar's ([`window_edge`]).
        //
        // [`window_edge`]: crate::input::seat_pointer::window_edge
        let border = if fixed || self.desktop_app {
            0
        } else {
            scaled(RESIZE_BORDER_AT_100, self.dpi()).min(self.caption_height())
        };
        let height = if self.has_caption() {
            self.standard_height()
        } else {
            0
        };
        let layout = CaptionLayout::new(self.shown.0, height, self.dpi(), border).for_app(
            self.app,
            self.dpi(),
            self.model,
        );
        if self.desktop_app && !self.resizable {
            // A window of one size has nothing to maximize.
            layout.without_maximize()
        } else {
            layout
        }
    }

    /// The title bar's band when the guest has not been told it yet: its height, which is the
    /// app's top inset, its height while the app draws its own title bar, and how far the
    /// icon's cell and the caption buttons reach in from its ends, which an app drawing its own
    /// title bar keeps clear. A window with no title bar has an empty band.
    pub fn caption_change(&mut self) -> Option<CaptionBand> {
        // A full screen window's title bar shows over the app only for a moment, so the app
        // is given no band for it.
        let shown = self.mode.effective() == WindowMode::Normal && self.has_caption();
        let band = if shown {
            window_band(
                self.standard_height(),
                self.dpi(),
                self.app.forced,
                self.model,
            )
        } else {
            CaptionBand::default()
        };
        if self.caption_told == Some(band) {
            return None;
        }
        self.caption_told = Some(band);
        Some(band)
    }

    /// `xdg_toplevel.configure`: the desktop proposes `logical` (0 on an axis leaves it to
    /// the window) with `states`.
    pub fn configure(&mut self, logical: (i32, i32), states: States) -> Vec<Reported> {
        let mut reported = Vec::new();
        let before = self.states;
        self.states = states;
        if states.activated != before.activated {
            reported.push(Reported::Focus(states.activated));
        }
        if states.suspended != before.suspended {
            reported.push(Reported::Shown(!states.suspended));
        }
        if states.resizing && !before.resizing {
            reported.push(Reported::Dragging(true));
        }
        if states.held() != before.held() {
            reported.push(Reported::Held(states.held()));
        }
        let sized = logical.0 > 0 && logical.1 > 0;
        let kept = self.given.is_some() || self.kept.is_some();
        self.given = (states.held() && sized).then_some(Given {
            logical,
            fits: !states.maximized && !states.fullscreen,
        });
        let size = if sized {
            Some(self.to_pixels(logical))
        } else if kept && self.given.is_none() && !states.resizing {
            // The desktop leaves the size of a restored window to it.
            Some(self.normal)
        } else {
            None
        };
        if let Some(size) = size {
            // A window that keeps its shape takes the largest size of its ratio inside the
            // proposal: a corner drag, a maximise or a tiling. Wayland lets a window take less
            // than it is proposed, and the desktop keeps the corner opposite the one dragged.
            let size = match self.aspect {
                Some(aspect) if !states.fullscreen => aspect.fit_inside(size),
                _ => size,
            };
            if Some(size) != self.proposed && size != self.shown {
                reported.push(Reported::Resized {
                    width: size.0,
                    height: size.1,
                });
            }
            self.proposed = Some(size);
        }
        if !states.resizing && before.resizing {
            reported.push(Reported::Dragging(false));
        }
        reported
    }

    /// The size `given` is of the window's pixels. A window that keeps its shape has it wherever
    /// it may be smaller than its place. Maximized it may not (xdg-shell has the window be
    /// exactly the size it is given, or ends the program's connection), so it is that size with
    /// its frame in the middle. Windows keeps such a window smaller than its place instead,
    /// because there a window may choose its size while it is maximized (`WM_WINDOWPOSCHANGING`).
    fn size_of(&self, given: Given) -> (u32, u32) {
        let size = self.to_pixels(given.logical);
        match self.aspect.filter(|_| given.fits) {
            Some(aspect) => aspect.fit_inside(size),
            None => size,
        }
    }

    /// `xdg_surface.configure`: the window acknowledged the last [`Self::configure`], and its
    /// next frame has to keep to it. A window the desktop gave a size takes it now. One that is
    /// restored takes its restored size now, and has its frames' size again once the task has
    /// drawn for it.
    pub fn acknowledged(&mut self) {
        let before = std::mem::replace(&mut self.kept, self.given);
        if let Some(given) = self.kept {
            self.restoring = false;
            self.keep(self.size_of(given));
            return;
        }
        if before.is_none() && !self.restoring {
            return;
        }
        match self.proposed {
            Some(size) if !self.states.resizing => {
                self.restoring = true;
                self.keep(size);
                if !self.follow.pending() {
                    self.let_go();
                }
            }
            _ => self.let_go(),
        }
    }

    /// The window is `view` from now on, whatever size its frames are.
    fn keep(&mut self, view: (u32, u32)) {
        let before = self.follow.view();
        self.follow.set_held(true);
        self.follow.view_taken(view);
        self.shown = view;
        let (Some(frame), Some(layout)) = (self.frame, self.layout) else {
            return;
        };
        if view == before {
            self.layout = Some(self.lay_out(frame));
            return;
        }
        // A Wayland client does not know its place on the screen. The desktop gives the size
        // where the window is, which is all the rule asks of the place.
        let at = |size| ScreenRect {
            origin: (0, 0),
            size,
        };
        let (old, new) = (at(before), at(view));
        if (self.follow.grew(old, new, layout.placement)).is_none() {
            self.follow.shrank(old, new, frame, self.frame_scale);
        }
        self.layout = Some(self.lay_out(frame));
    }

    /// The window has its frames' size again, whichever comes next.
    pub fn let_go(&mut self) {
        self.restoring = false;
        self.kept = None;
        self.follow.set_held(false);
        if let Some(frame) = self.frame {
            self.show_frame(frame);
        }
    }

    /// Whether the window waits for the task's frame of the size it was restored to.
    pub fn restoring(&self) -> bool {
        self.restoring
    }

    /// The window left the screen, and gets its size and states anew when it comes back.
    pub fn unmapped(&mut self) {
        self.given = None;
        self.let_go();
    }

    /// Whether the desktop gives the window its size now.
    fn keeps_size(&self) -> bool {
        self.kept.is_some()
    }

    /// The size a window the user may not resize stays at: not the one the desktop gives it.
    pub fn fixed_size(&self) -> (u32, u32) {
        if self.keeps_size() || self.restoring {
            self.normal
        } else {
            self.shown
        }
    }

    /// The window shows a frame of `frame` task pixels now, a new one or its last one again.
    /// Returns where. The window takes the frame's size unless the desktop gave it one.
    pub fn show_frame(&mut self, frame: (u32, u32)) -> FrameLayout {
        let size = self.frame_in_window(frame);
        self.frame = Some(frame);
        if self.follow.held() {
            self.follow.frame_arrived(size);
            if self.restoring && !self.follow.pending() {
                self.restoring = false;
                self.follow.set_held(false);
            }
        }
        if !self.follow.held() {
            self.frame_shown(size);
        }
        let layout = self.lay_out(frame);
        self.layout = Some(layout);
        layout
    }

    /// Where a frame of `frame` task pixels goes, by the rule every host uses.
    fn lay_out(&self, frame: (u32, u32)) -> FrameLayout {
        let view = self.follow.view();
        let in_place = self.follow.in_place();
        let placement = match in_place {
            Some(in_place) => in_place.placement,
            // A frame drawn for this size covers it, though rounding it at the scale can land a
            // pixel off.
            None if self.frame_in_window(frame) == view => FramePlacement {
                scale: self.frame_scale,
                origin: (0, 0),
                size: view,
            },
            None => shown_frame_placement(
                frame,
                view,
                self.frame_scale,
                self.follow.held(),
                self.follow.stretched(),
            ),
        };
        let visible = in_place.as_ref().map_or(
            Area {
                origin: placement.origin,
                size: placement.size,
            },
            InPlaceFrame::visible,
        );
        FrameLayout {
            view,
            placement,
            visible,
            waits: in_place.is_some(),
        }
    }

    /// The output scale changed (`wl_surface.preferred_buffer_scale`, or the output the
    /// window entered). Returns the new DPI when it changed.
    pub fn rescale(&mut self, scale: u32) -> Option<u32> {
        self.rescale_120(scale.max(1).saturating_mul(WHOLE))
    }

    /// The scale changed to this many 120ths (`wp_fractional_scale_v1.preferred_scale`), as
    /// [`Self::rescale`] says it. A desktop that shows a pixel smaller than its own scales the
    /// window down itself: a window of fewer pixels than units could not be exactly as large as
    /// the desktop wants it.
    pub fn rescale_120(&mut self, scale: u32) -> Option<u32> {
        let scale = scale.clamp(WHOLE, 16 * WHOLE);
        if scale == self.scale_120 {
            return None;
        }
        self.scale_120 = scale;
        self.proposed = None;
        // The size the desktop gave is in its units: it is another number of pixels now.
        if let Some(given) = self.kept {
            let view = self.follow.scale_changed(self.size_of(given));
            self.follow.view_taken(view);
            self.shown = view;
            self.layout = self.frame.map(|frame| self.lay_out(frame));
        } else if self.restoring {
            self.let_go();
        }
        Some(self.dpi())
    }

    /// The window shows a frame filling `size` of its pixels: that is its size now, unless the
    /// desktop gave it one. A frame shown at a scale fills its own size at that scale.
    pub fn frame_shown(&mut self, size: (u32, u32)) {
        if self.follow.held() {
            return;
        }
        self.follow.view_taken(size);
        self.follow.frame_arrived(size);
        self.shown = size;
        self.normal = size;
    }

    /// The pixels a frame of `frame` task pixels fills at the window's frame scale. A frame
    /// of the task size the window's size, or the size the desktop last proposed, was turned
    /// into is that size exactly, though rounding it back at the scale can land a pixel off.
    pub fn frame_in_window(&self, frame: (u32, u32)) -> (u32, u32) {
        let mut views = vec![self.shown];
        views.extend(self.proposed);
        window_size_of(frame, self.frame_scale, &views)
    }
}

/// The title bar band a window with a title bar shows on an output of `dpi` (96 is scale 1), in
/// its pixels, with its height over an app that draws its own title bar: what
/// [`Toplevel::caption_change`] reports for a window there, measured with `model`, which the
/// session tells the guest for each output before any window opens on it.
pub fn caption_band_at(model: &DisplayModel, dpi: u32) -> CaptionBand {
    window_band(scaled(CAPTION_AT_100, dpi), dpi, false, model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> Toplevel {
        Toplevel::new(
            &crate::compositor::display_model::TRACED,
            7,
            "com.example",
            "Example",
            (400, 600),
        )
    }

    #[test]
    fn lfr4_a_size_goes_to_pixels_and_back_unchanged() {
        let mut window = window();
        for (scale, dpi) in [(150, 120), (160, 128), (180, 144), (210, 168), (300, 240)] {
            assert_eq!(window.rescale_120(scale), Some(dpi));
            assert!(!window.has_whole_scale());
            for side in 1..2_000 {
                let pixels = window.to_pixels((side, side));
                assert_eq!(window.to_logical(pixels), (side, side), "at {scale}");
            }
        }
        // A maximised window is exactly as large as the desktop gave it.
        window.rescale_120(150);
        let states = States {
            maximized: true,
            ..States::default()
        };
        window.configure((1537, 863), states);
        window.acknowledged();
        assert_eq!(window.shown, (1921, 1079));
        assert_eq!(window.to_logical(window.shown), (1537, 863));
    }

    #[test]
    fn lfr4_a_drawn_title_bar_has_the_hosts_buttons() {
        use crate::compositor::caption::{CaptionButton, CaptionHit, TitleBarHit};
        use crate::compositor::drawn_title_bar::TitleBar;
        let part = |window: &Toplevel, x: f64| {
            let (x, y) = window.point_to_pixels((x, 10.0));
            TitleBar::default().hit(&window.caption_layout(), x as i32, y as i32)
        };
        let button = |button| TitleBarHit::Window(CaptionHit::Button(button));
        for scale in [120, 180, 240] {
            let mut window = window();
            window.desktop_app = true;
            window.rescale_120(scale);
            window.shown = window.to_pixels((800, 600));
            assert_eq!(part(&window, 790.0), button(CaptionButton::Close));
            assert_eq!(part(&window, 740.0), button(CaptionButton::Maximize));
            assert_eq!(part(&window, 690.0), button(CaptionButton::Minimize));
            assert_eq!(
                part(&window, 400.0),
                TitleBarHit::Window(CaptionHit::Caption)
            );
            // A window of one size has nothing to maximize.
            window.resizable = false;
            assert_eq!(part(&window, 740.0), button(CaptionButton::Minimize));
        }
    }

    #[test]
    fn lfr4_the_title_bar_is_above_a_desktop_apps_frame_and_never_over_it() {
        let mut window = window();
        assert_eq!(window.rows_above_frame(), 0);
        window.desktop_app = true;
        window.rescale(2);
        assert_eq!(window.rows_above_frame(), 64);
        // The app draws it, or the desktop does.
        window.own_bar = false;
        assert_eq!((window.rows_above_frame(), window.caption_height()), (0, 0));
        window.own_bar = true;
        window.mode.app_asks(WindowMode::Fullscreen);
        window.mode_changed();
        assert_eq!(window.rows_above_frame(), 0);
        // Not even while the pointer is at the top edge: it would move the app's pixels.
        assert!(!window.pointer_at(Some(0.0)));
        assert_eq!(window.rows_above_frame(), 0);
    }

    #[test]
    fn lfr4_a_whole_scale_has_the_numbers_it_had_before_there_were_others() {
        let mut window = window();
        assert_eq!(window.rescale_120(120), None);
        for scale in 1..=4u32 {
            window.rescale(scale);
            assert!(window.has_whole_scale());
            assert_eq!((window.dpi(), window.whole_scale()), (96 * scale, scale));
            for side in 0..1_000 {
                let pixels = side * scale;
                assert_eq!(window.to_pixels((side as i32, 0)), (pixels, 0));
                assert_eq!(window.to_logical((side, 0)).0, side.div_ceil(scale) as i32);
                let place = side as i32 / scale as i32;
                assert_eq!(window.place_to_logical((side as i32, 0)).0, place);
            }
            assert_eq!(window.point_to_pixels((1.5, 0.0)).0, 1.5 * f64::from(scale));
        }
        // Nothing smaller than the desktop's own pixel, and nothing absurd.
        assert_eq!(window.rescale_120(60), Some(96));
        assert_eq!(window.rescale_120(u32::MAX), Some(96 * 16));
    }

    #[test]
    fn fr4_a_scaled_frame_of_the_proposed_size_fills_exactly_that_size() {
        use crate::compositor::window_sizing::{to_task_size, to_window_size};
        let mut window = window();
        // A task kept at 130 dpi on a 200% output: 262 window pixels per 130 task pixels.
        window.frame_scale = (131, 65);
        let states = States::default();
        window.configure((1009, 700), states);
        let asked = to_task_size((1009, 700), window.frame_scale);
        assert_eq!(asked, (501, 347));
        assert_eq!(to_window_size(asked, window.frame_scale), (1010, 699));
        // The frame drawn at the size asked for fills the size proposed, not a pixel off it.
        assert_eq!(window.frame_in_window(asked), (1009, 700));
        window.frame_shown(window.frame_in_window(asked));
        assert_eq!(window.shown, (1009, 700));
        // Another frame fills its own size at the scale.
        assert_eq!(window.frame_in_window((500, 347)), (1008, 699));
    }

    #[test]
    fn fr4_a_proposed_size_is_reported_once_in_pixels() {
        let mut window = window();
        window.rescale(2);
        let states = States {
            activated: true,
            ..States::default()
        };
        assert_eq!(
            window.configure((300, 200), states),
            vec![
                Reported::Focus(true),
                Reported::Resized {
                    width: 600,
                    height: 400
                }
            ]
        );
        assert_eq!(window.configure((300, 200), states), vec![]);
        assert_eq!(
            window.configure((0, 0), states),
            vec![],
            "no size: the window decides"
        );
    }

    #[test]
    fn fr4_the_window_keeps_the_size_of_the_frame_it_shows_until_a_new_one_comes() {
        let mut window = window();
        window.configure((500, 700), States::default());
        assert_eq!(
            window.shown,
            (400, 600),
            "nothing is stretched to the new size"
        );
        window.frame_shown((500, 700));
        assert_eq!(window.geometry().client, (500, 700));
    }

    #[test]
    fn fr4_dragging_an_edge_starts_and_ends_a_live_resize() {
        let mut window = window();
        let dragging = States {
            resizing: true,
            ..States::default()
        };
        assert_eq!(
            window.configure((410, 600), dragging),
            vec![
                Reported::Dragging(true),
                Reported::Resized {
                    width: 410,
                    height: 600
                }
            ]
        );
        assert_eq!(
            window.configure((420, 600), States::default()),
            vec![
                Reported::Resized {
                    width: 420,
                    height: 600
                },
                Reported::Dragging(false)
            ]
        );
    }

    #[test]
    fn fr4_moving_to_a_scaled_output_changes_the_dpi() {
        let mut window = window();
        assert_eq!(window.dpi(), 96);
        assert_eq!(window.rescale(2), Some(192));
        assert_eq!(window.rescale(2), None);
        assert_eq!(window.to_logical((401, 600)), (201, 300));
    }

    #[test]
    fn fr10_a_minimized_window_says_it_is_hidden() {
        let mut window = window();
        let hidden = States {
            suspended: true,
            ..States::default()
        };
        assert_eq!(
            window.configure((0, 0), hidden),
            vec![Reported::Shown(false)]
        );
        assert_eq!(
            window.configure((0, 0), States::default()),
            vec![Reported::Shown(true)]
        );
    }

    #[test]
    fn fr22_the_title_bar_scales_and_goes_away_in_full_screen() {
        let mut window = window();
        assert_eq!(window.caption_height(), 32);
        assert_eq!(window.caption_change().map(|band| band.height), Some(32));
        assert_eq!(window.caption_change(), None);
        window.rescale(2);
        assert_eq!(window.caption_change().map(|band| band.height), Some(64));
        window.mode.toggle_fullscreen();
        assert_eq!(window.caption_height(), 0);
        assert_eq!(window.caption_change(), Some(CaptionBand::default()));
    }

    #[test]
    fn fr30_the_caption_appears_at_the_top_edge_in_full_screen() {
        let mut window = window();
        // An ordinary window's title bar does not come and go.
        assert!(!window.pointer_at(Some(0.0)));
        assert!(window.has_caption());
        window.mode.toggle_fullscreen();
        window.mode_changed();
        assert!(!window.has_caption());
        assert_eq!(window.caption_change(), Some(CaptionBand::default()));
        // The top edge brings it out, with its buttons, and the app is given no band for it.
        assert!(!window.pointer_at(Some(300.0)));
        assert!(window.pointer_at(Some(0.0)));
        assert!(window.has_caption());
        assert_eq!(window.caption_height(), 32);
        assert_eq!(window.caption_change(), None);
        // It stays while the pointer is over the band and goes below it or out of the window.
        assert!(!window.pointer_at(Some(20.0)));
        assert!(window.pointer_at(Some(40.0)));
        assert!(!window.has_caption());
        window.pointer_at(Some(0.0));
        assert!(window.pointer_at(None));
    }

    #[test]
    fn fr30_a_touch_dragged_down_from_the_top_edge_reveals_the_caption_like_alt() {
        use crate::input::{ContactPhase, PointerTool};
        let finger = |phase, y| WindowInput::Contact {
            tool: PointerTool::Touch,
            pointer_id: 3,
            phase,
            position: (100.0, y),
            pressure: None,
            buttons: 0,
            tilt: (0.0, 0.0),
        };
        let mut window = window();
        // An ordinary window gives the drag to the app.
        let landed = finger(ContactPhase::Down, 0.0);
        assert_eq!(window.touch(landed, 0), (SwipeStep::Deliver(landed), false));
        let moved = finger(ContactPhase::Move, 80.0);
        assert_eq!(window.touch(moved, 10), (SwipeStep::Deliver(moved), false));
        window.touch(finger(ContactPhase::Up, 80.0), 20);
        window.mode.toggle_fullscreen();
        window.mode_changed();
        // Full screen: the drag brings the title bar out and is cancelled in the app.
        window.touch(landed, 100);
        let (step, revealed) = window.touch(moved, 150);
        assert_eq!(step, SwipeStep::Reveal(finger(ContactPhase::Cancel, 80.0)));
        assert!(revealed);
        assert!(window.has_caption());
        assert_eq!(
            window.touch(finger(ContactPhase::Up, 80.0), 200).0,
            SwipeStep::Drop
        );
        // The pointer going below the band does not take it away; a press in the app does.
        assert!(!window.pointer_at(Some(300.0)));
        assert!(window.has_caption());
        assert!(window.press_in_app());
        assert!(!window.has_caption());
        assert!(!window.press_in_app());
    }

    #[test]
    fn fr22_a_screenshot_of_a_window_at_another_scale_leaves_out_the_bands_rows_of_the_frame() {
        use crate::compositor::window_sizing::{density_for_dpi, scale_between};
        let model = &crate::compositor::display_model::TRACED;
        let mut window = window();
        assert_eq!(window.caption_rows_in_frame(), 32);
        // A task kept at 100% (130 dpi) shown at 125% (164 dpi): the 32 window pixels of the
        // band cover 25 rows of the task's frame, not 32.
        window.frame_scale = scale_between(density_for_dpi(model, 120), density_for_dpi(model, 96));
        assert_eq!(window.frame_scale, (82, 65));
        assert_eq!(window.caption_height(), 32);
        assert_eq!(window.caption_rows_in_frame(), 25);
        // At 200% a task kept at 100% is shown at 262 per 130: 64 window pixels, 32 rows.
        window.rescale(2);
        window.frame_scale = scale_between(density_for_dpi(model, 192), density_for_dpi(model, 96));
        assert_eq!(window.caption_rows_in_frame(), 32);
        window.mode.toggle_fullscreen();
        assert_eq!(window.caption_rows_in_frame(), 0);
    }

    #[test]
    fn fr22_a_maximized_window_has_no_resize_edge_in_its_title_bar() {
        let mut window = window();
        assert!(window.caption_layout().resize_border > 0);
        window.configure(
            (0, 0),
            States {
                maximized: true,
                ..States::default()
            },
        );
        assert_eq!(window.caption_layout().resize_border, 0);
    }

    #[test]
    fn fr4_a_maximized_or_full_screen_window_reports_that_it_keeps_its_size() {
        let mut window = window();
        let maximized = States {
            maximized: true,
            ..States::default()
        };
        assert_eq!(
            window.configure((0, 0), maximized),
            vec![Reported::Held(true)]
        );
        assert_eq!(window.configure((0, 0), maximized), vec![]);
        let fullscreen = States {
            fullscreen: true,
            ..States::default()
        };
        assert_eq!(window.configure((0, 0), fullscreen), vec![]);
        assert_eq!(
            window.configure((0, 0), States::default()),
            vec![Reported::Held(false)]
        );
    }

    const NORMAL: States = States {
        maximized: false,
        fullscreen: false,
        tiled: false,
        resizing: false,
        activated: false,
        suspended: false,
    };
    const MAXIMIZED: States = States {
        maximized: true,
        ..NORMAL
    };
    const FULLSCREEN: States = States {
        fullscreen: true,
        ..NORMAL
    };
    const TILED: States = States {
        tiled: true,
        ..NORMAL
    };

    /// The window after the desktop gave it `logical` in `states` and it acknowledged that.
    fn configured(window: &mut Toplevel, logical: (i32, i32), states: States) -> Vec<Reported> {
        let reported = window.configure(logical, states);
        window.acknowledged();
        reported
    }

    /// A window that shows a frame of `size`, at that size.
    fn showing(size: (u32, u32)) -> Toplevel {
        let mut window = window();
        window.show_frame(size);
        assert_eq!(window.shown, size);
        window
    }

    fn resized((width, height): (u32, u32)) -> Reported {
        Reported::Resized { width, height }
    }

    fn area(origin: (u32, u32), size: (u32, u32)) -> Area {
        Area { origin, size }
    }

    #[test]
    fn fr4_a_maximized_or_snapped_window_shows_a_smaller_frame_unscaled_from_its_top_left() {
        // A monitor of 1920 by 1080 with a panel 40 high; the title bar is inside the window.
        for (states, given) in [(MAXIMIZED, (1920, 1040)), (TILED, (960, 1040))] {
            let mut window = showing((400, 600));
            let reported = configured(&mut window, given, states);
            let view = (given.0 as u32, given.1 as u32);
            assert_eq!(reported, vec![Reported::Held(true), resized(view)]);
            assert_eq!(window.shown, view, "it is the size the desktop gave it");
            assert_eq!(window.caption_layout().width, view.0);
            // Its last frame, drawn again, is where it was: 1:1, with the rest filled.
            let layout = window.show_frame((400, 600));
            assert_eq!(layout.view, view);
            assert_eq!(layout.visible, area((0, 0), (400, 600)));
            assert_eq!(layout.placement.size, (400, 600));
            assert!(!layout.covers());
            // Then the task's frame of the size covers it, with nothing filled.
            let layout = window.show_frame(view);
            assert!(layout.covers());
            assert_eq!(layout.placement.size, view);
        }
    }

    #[test]
    fn fr4_a_maximized_window_shows_a_larger_frame_cut_from_its_top_left() {
        let mut window = showing((2560, 1400));
        configured(&mut window, (1920, 1040), MAXIMIZED);
        let layout = window.show_frame((2560, 1400));
        assert_eq!(window.shown, (1920, 1040));
        assert_eq!(layout.placement.size, (2560, 1400), "it is not scaled");
        assert_eq!(layout.visible, area((0, 0), (1920, 1040)));
        assert!(layout.covers());
    }

    #[test]
    fn fr30_a_full_screen_window_is_never_larger_than_its_monitor() {
        // A task that filled Android's square display, as large as the monitor is wide.
        let mut window = showing((1920, 1920));
        let reported = window.configure((1920, 1080), FULLSCREEN);
        assert!(reported.contains(&resized((1920, 1080))));
        assert_eq!(
            window.show_frame((1920, 1920)).view,
            (1920, 1920),
            "it is not held to a state it has not acknowledged"
        );
        window.acknowledged();
        let layout = window.show_frame((1920, 1920));
        assert_eq!(layout.view, (1920, 1080));
        assert_eq!(layout.placement.size, (1920, 1920));
        assert_eq!(layout.visible, area((0, 0), (1920, 1080)));
        assert!(window.show_frame((1920, 1080)).covers());
    }

    #[test]
    fn fr30_a_full_screen_window_fills_what_a_smaller_frame_leaves() {
        let mut window = showing((400, 600));
        configured(&mut window, (1920, 1080), FULLSCREEN);
        let layout = window.show_frame((400, 600));
        assert_eq!(layout.view, (1920, 1080));
        assert_eq!(layout.visible, area((0, 0), (400, 600)));
        // The guest's answer can be a frame that does not cover the window: it is in the
        // middle then, as on every host.
        let layout = window.show_frame((1000, 1080));
        assert_eq!(layout.visible, area((460, 0), (1000, 1080)));
        assert!(!layout.covers());
    }

    #[test]
    fn fr4_a_restored_window_takes_its_size_at_once_and_its_frame_is_cut_to_it() {
        // Weston leaves the size to the window (0 by 0); Mutter and KWin say it.
        for restored in [(0, 0), (400, 600)] {
            let mut window = showing((400, 600));
            configured(&mut window, (1920, 1040), MAXIMIZED);
            window.show_frame((1920, 1040));
            let reported = configured(&mut window, restored, NORMAL);
            assert_eq!(reported, vec![Reported::Held(false), resized((400, 600))]);
            let layout = window.show_frame((1920, 1040));
            assert_eq!(layout.view, (400, 600));
            assert_eq!(layout.placement.size, (1920, 1040), "it is not scaled");
            assert_eq!(layout.visible, area((0, 0), (400, 600)));
            // An activation in between changes nothing.
            let active = States {
                activated: true,
                ..NORMAL
            };
            configured(&mut window, restored, active);
            assert_eq!(window.show_frame((1920, 1040)).view, (400, 600));
            // Once the task has drawn for it, the window has its frames' size again.
            assert!(window.show_frame((400, 600)).covers());
            assert!(!window.restoring());
            assert_eq!(window.show_frame((500, 700)).view, (500, 700));
        }
    }

    #[test]
    fn fr4_a_snap_that_is_narrower_and_taller_cuts_one_side_and_fills_the_other() {
        let mut window = showing((1200, 800));
        configured(&mut window, (960, 1040), TILED);
        let layout = window.show_frame((1200, 800));
        assert_eq!(layout.view, (960, 1040));
        assert_eq!(layout.visible, area((0, 0), (960, 800)));
        assert!(!layout.covers());
    }

    #[test]
    fn fr4_a_restored_window_whose_task_keeps_its_size_has_that_size() {
        let mut window = showing((400, 600));
        configured(&mut window, (1920, 1040), MAXIMIZED);
        window.show_frame((1920, 1040));
        configured(&mut window, (0, 0), NORMAL);
        assert!(window.restoring());
        window.let_go();
        assert_eq!(window.shown, (1920, 1040));
        assert!(window.show_frame((1920, 1040)).covers());
    }

    #[test]
    fn fr4_an_edge_drag_shows_only_frames_of_the_windows_size() {
        let resizing = States {
            resizing: true,
            ..NORMAL
        };
        let mut window = showing((400, 600));
        for size in [(500, 700), (300, 200)] {
            configured(&mut window, size, resizing);
            let layout = window.show_frame((400, 600));
            assert_eq!(layout.view, (400, 600), "the window waits for its frame");
            assert!(layout.covers());
        }
        assert!(window.show_frame((300, 200)).covers());
        assert_eq!(window.shown, (300, 200));
        // Dragging an edge of a snapped window is the user's size, not the snap's.
        configured(&mut window, (960, 1040), TILED);
        window.show_frame((960, 1040));
        let dragging = States {
            tiled: true,
            ..resizing
        };
        configured(&mut window, (900, 1040), dragging);
        assert_eq!(window.show_frame((960, 1040)).view, (960, 1040));
        assert_eq!(window.show_frame((900, 1040)).view, (900, 1040));
    }

    #[test]
    fn fr4_a_window_given_a_size_is_that_size_in_the_desktops_units_at_every_scale() {
        let mut window = showing((400, 600));
        configured(&mut window, (1920, 1040), MAXIMIZED);
        window.rescale(2);
        let layout = window.show_frame((400, 600));
        assert_eq!(layout.view, (3840, 2080));
        assert_eq!(window.to_logical(layout.view), (1920, 1040));
    }

    #[test]
    fn fr4_a_window_that_keeps_its_shape_fills_beside_it_when_it_is_maximized() {
        let mut window = showing((400, 600));
        window.aspect = Some(crate::compositor::aspect::Aspect::of((2, 3)).unwrap());
        let reported = configured(&mut window, (1920, 1050), MAXIMIZED);
        assert!(reported.contains(&resized((700, 1050))));
        assert_eq!(window.shown, (1920, 1050));
        let layout = window.show_frame((700, 1050));
        assert_eq!(layout.visible, area((610, 0), (700, 1050)));
        // Tiled, it may be smaller than its place, so it has its shape.
        configured(&mut window, (960, 1050), TILED);
        assert_eq!(window.shown, (700, 1050));
        assert!(window.show_frame((700, 1050)).covers());
    }

    #[test]
    fn fr6_a_point_of_a_window_that_keeps_its_size_is_the_point_its_frame_shows_there() {
        let mut window = showing((400, 600));
        configured(&mut window, (1920, 1080), FULLSCREEN);
        window.show_frame((400, 600));
        window.show_frame((1000, 1080));
        window.task = (1000, 1080);
        let point = window.on_frame((470.0, 20.0));
        assert_eq!(window.geometry().to_guest(point), (10.0, 20.0));
        let cursor = ImeCursor {
            left: 10,
            top: 20,
            right: 12,
            bottom: 40,
        };
        assert_eq!(
            window.ime_cursor(cursor),
            ImeCursor {
                left: 470,
                right: 472,
                ..cursor
            }
        );
    }

    #[test]
    fn fr4_what_a_frame_leaves_of_a_window_is_filled_with_the_apps_colour() {
        let mut window = showing((400, 600));
        configured(&mut window, (1920, 1040), MAXIMIZED);
        let layout = window.show_frame((400, 600));
        let theme = || 0xFF11_1111;
        let app = BandSample {
            band: Some(0xFF20_4060),
            ..BandSample::default()
        };
        assert_eq!(layout.fill(app, Some(0x44_5566), theme), 0xFF20_4060);
        let unknown = BandSample::default();
        assert_eq!(layout.fill(unknown, Some(0x44_5566), theme), 0xFF44_5566);
        assert_eq!(layout.fill(unknown, None, theme), 0xFF11_1111);
    }

    #[test]
    fn fr22_the_guest_hears_how_far_the_icon_cell_and_buttons_reach_into_the_band() {
        let mut window = window();
        // At 100%: the icon's cell ends 40 px in from the left (16 px padding, a 16 px icon
        // and half the padding after it), and the three 46 px buttons take 138 px at the right.
        assert_eq!(
            window.caption_change(),
            Some(CaptionBand {
                height: 32,
                start_width: 40,
                end_width: 138,
                app_drawn_height: 35,
            })
        );
        // They scale with the window, and a resize changes nothing the guest is told.
        window.frame_shown((900, 700));
        assert_eq!(window.caption_change(), None);
        window.rescale(2);
        assert_eq!(
            window.caption_change(),
            Some(CaptionBand {
                height: 64,
                start_width: 80,
                end_width: 276,
                app_drawn_height: 69,
            })
        );
    }

    #[test]
    fn fr22_an_app_drawn_band_is_as_high_as_chromes_tab_strip_at_100_150_and_200_percent() {
        let mut window = window();
        let drawn = AppTitleBar {
            app_drawn: true,
            forced: false,
        };
        // A window whose app does not draw its own title bar keeps its band.
        assert_eq!(window.caption_height(), 32);
        assert!(window.set_app(drawn));
        assert!(!window.set_app(drawn), "told once");
        // Chrome's 40 dp tab strip and 2 dp above it at the task's density: 35 px at 100%.
        assert_eq!(window.caption_height(), 35);
        assert_eq!(window.caption_layout().height, 35);
        assert_eq!(window.caption_rows_in_frame(), 35);
        window.rescale(2);
        assert_eq!(window.caption_height(), 69);
        // The guest is told the same band whatever the app does: it picks the height.
        let told = window.caption_change().unwrap();
        assert_eq!((told.height, told.app_drawn_height), (64, 69));
        // Full screen still has no band.
        window.mode.toggle_fullscreen();
        assert_eq!(window.caption_height(), 0);
        // An app that stops drawing its own title bar gives the band back.
        window.mode.toggle_fullscreen();
        assert!(window.set_app(AppTitleBar::default()));
        assert_eq!(window.caption_height(), 64);
    }

    #[test]
    fn fr22_a_forced_window_tells_the_guest_no_icon_cell() {
        let mut window = window();
        let first = window.caption_change().unwrap();
        assert_eq!(first.start_width, 40);
        // A forced app's window leaves the icon's cell out of its band, and says so.
        assert!(window.set_app(AppTitleBar {
            app_drawn: true,
            forced: true,
        }));
        assert_eq!(window.caption_layout().icon_cell(), None);
        assert_eq!(
            window.caption_change(),
            Some(CaptionBand {
                start_width: 0,
                ..first
            })
        );
        // Forced without drawing its own title bar is not forced.
        assert!(window.set_app(AppTitleBar {
            app_drawn: false,
            forced: true,
        }));
        assert_eq!(window.app, AppTitleBar::default());
        assert_eq!(window.caption_change(), Some(first));
    }
}

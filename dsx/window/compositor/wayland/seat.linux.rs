//! The seat: pointer, keyboard, touch, pen and input method, turned into the guest's input.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::compositor::caption::{CaptionButton, CaptionHit};
use crate::compositor::window_hosts::FromHost;
use crate::compositor::window_mode::SwipeStep;
use crate::ime::ImeCursor;
use crate::input::{ContactPhase, InputEvent, PointerTool, WindowInput};
use crate::key_map::MapEnd;
use crate::keys::{keycode, meta, KeyInput};
use crate::pointer_lock::RawMouse;
use crate::window_words::PointerLook;
use wayland_client::protocol::{
    wl_keyboard::{self, WlKeyboard},
    wl_pointer::{self, WlPointer},
    wl_seat::{self, WlSeat},
    wl_shm::Format,
    wl_surface::WlSurface,
    wl_touch::{self, WlTouch},
};
use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_pad_group_v2::{self, ZwpTabletPadGroupV2},
    zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2,
    zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2,
    zwp_tablet_pad_v2::{self, ZwpTabletPadV2},
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
    zwp_tablet_v2::ZwpTabletV2,
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3,
};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::menu::{MenuPlace, MenuSurface};
use super::shm::ShmBuffer;
use super::widgets::WidgetSurface;
use super::{task_of, Event, State};
use crate::compositor::drawn_window_menu::{
    desktop_menu_point, opens_window_menu, size_edge, MoveSize,
};
use crate::compositor::toplevel::Toplevel;
use crate::input::seat_keys::{
    self as keymap, evdev_key, guest_key, HeldKeys, SeatInput, SeatLayout,
};
use crate::input::seat_pen::{Pen, PenFrame, PenTool};
use crate::input::seat_pointer::{evdev_button, mouse_button, window_hit, Scroll, WindowHit};
use crate::input::xkb::Typed;

/// Whether the guest types with the keyboard itself.
fn types_itself() -> bool {
    super::desktop_names().guest_model.types_itself
}

/// How long two clicks on the title bar may be apart to count as a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// What a held key repeats.
#[derive(Debug, Clone)]
enum Repeating {
    Text(String),
    Key(u32),
}

/// A pen, and the window it is over.
#[derive(Debug, Default)]
struct WindowPen {
    task: Option<i32>,
    /// The widget whose window the pen is over.
    widget: Option<i32>,
    /// The surface it is over.
    surface: Option<WlSurface>,
    /// Whether it went down on the window's frame, which has it until it comes up.
    in_frame: bool,
    tool: Pen,
}

/// A press on a title bar that may become a drag of the window.
#[derive(Debug, Clone, Copy)]
struct BarPress {
    task_id: i32,
    serial: u32,
    /// Where, in the desktop's units.
    at: (f64, f64),
}

/// How far apart two clicks may be to count as one place, in the desktop's units, and how far a
/// press goes before it is a drag.
const CLICK_REACH: f64 = 4.0;

fn is_far(from: (f64, f64), to: (f64, f64)) -> bool {
    (to.0 - from.0).hypot(to.1 - from.1) > CLICK_REACH
}

/// The seat's input state.
pub struct SeatState {
    pub pointer_focus: Option<i32>,
    pub keyboard_focus: Option<i32>,
    /// The pointer's position on its window, in logical units.
    position: (f64, f64),
    /// The surface of its window the pointer is on, which its places are from.
    surface: Option<WlSurface>,
    scroll: Scroll,
    /// The caption button a press started on, while it is held.
    pressed_button: Option<CaptionButton>,
    /// Whether a press started on the back arrow, while it is held.
    pressed_back: bool,
    /// Whether the pointer is on the window menu, and where on it, in logical units.
    pub(crate) on_menu: bool,
    menu_position: (f64, f64),
    /// Whether the window's app has the pointer's buttons, so the title bar keeps out.
    pub(crate) pointer_in_app: bool,
    /// The window the user pressed in last, with a button, a finger or a pen, and the press.
    pub(crate) pressed: Option<(i32, u32)>,
    /// Whether the pointer is over what the window's app drew, and not its frame.
    on_content: bool,
    /// How the pointer looks now, as the desktop was last told.
    look: Option<PointerLook>,
    pub(crate) enter_serial: u32,
    /// Each finger in an app: its window, where it is, in pixels of the window, and the surface
    /// it went down on.
    touches: HashMap<i32, (i32, (f64, f64), WlSurface)>,
    /// A press on the title bar of a desktop app's window, which moves the window once the
    /// pointer goes on with it.
    bar_press: Option<BarPress>,
    /// A touch on a caption button of a full screen window's revealed title bar: its id, its
    /// window, the button it pressed and where it landed, in pixels of the window.
    band_touch: Option<(i32, i32, CaptionButton, (f64, f64))>,
    pen: WindowPen,
    /// The locks on, as the guest names them.
    locks: u32,
    repeat_rate: i32,
    repeat_delay: i32,
    repeat: Option<(u32, Repeating, Instant)>,
    /// The time of the last key event, and when it came, to time repeats and releases.
    key_clock: (u32, Instant),
    /// The arrow shown where the desktop has no cursor shapes to name.
    arrow: Option<(WlSurface, ShmBuffer)>,
    /// A key whose press opened the window menu, so its release goes nowhere.
    swallow_release: Option<u32>,
    /// The keys down in a guest that types with the keyboard itself.
    held_keys: HeldKeys,
    /// The layout of the keyboard's in use, and what the guest was last told it types.
    group: u32,
    layout: Option<SeatLayout>,
}

impl SeatState {
    /// Forgets the cursor shape set last, so the next motion sets one again.
    pub(crate) fn reset_shape(&mut self) {
        self.look = None;
    }

    /// The task's window is gone, and what the user was doing in it with it.
    pub(crate) fn window_gone(&mut self, task_id: i32) {
        if self.keyboard_focus == Some(task_id) {
            self.keyboard_focus = None;
            self.held_keys = HeldKeys::default();
        }
        if self.pointer_focus == Some(task_id) {
            self.pointer_focus = None;
        }
        if self.pen.task == Some(task_id) {
            self.pen.task = None;
        }
        self.touches.retain(|_, (task, ..)| *task != task_id);
        self.bar_press.take_if(|press| press.task_id == task_id);
        self.pressed.take_if(|(pressed, _)| *pressed == task_id);
    }

    pub(crate) fn look(&self) -> Option<&PointerLook> {
        self.look.as_ref()
    }

    pub(crate) fn look_given(&mut self, look: PointerLook) {
        self.look = Some(look);
    }

    /// Whether the pointer looks as the app of the task's window has it now.
    pub(crate) fn shows_app_look(&self, task_id: i32) -> bool {
        self.pointer_focus == Some(task_id) && self.on_content
    }

    /// The task whose window the pen is over, and the surface of it.
    pub(crate) fn pen_over(&self) -> Option<(i32, &WlSurface)> {
        self.pen.task.zip(self.pen.surface.as_ref())
    }
}

impl Default for SeatState {
    fn default() -> SeatState {
        SeatState {
            pointer_focus: None,
            keyboard_focus: None,
            position: (0.0, 0.0),
            surface: None,
            scroll: Scroll::default(),
            pressed_button: None,
            pressed_back: false,
            on_menu: false,
            menu_position: (0.0, 0.0),
            pointer_in_app: false,
            pressed: None,
            on_content: false,
            look: None,
            enter_serial: 0,
            touches: HashMap::new(),
            band_touch: None,
            bar_press: None,
            pen: WindowPen::default(),
            locks: 0,
            repeat_rate: 0,
            repeat_delay: 0,
            repeat: None,
            key_clock: (0, Instant::now()),
            arrow: None,
            swallow_release: None,
            held_keys: HeldKeys::default(),
            group: 0,
            layout: None,
        }
    }
}

impl State {
    pub(crate) fn seat_ready(&mut self, seat: WlSeat) {
        if let Some(manager) = &self.data_manager {
            self.data_device = Some(manager.get_data_device(&seat, &self.qh, ()));
        }
        if let Some(manager) = &self.text_input_manager {
            self.text_input = Some(manager.get_text_input(&seat, &self.qh, ()));
        }
        if let Some(manager) = &self.tablet_manager {
            manager.get_tablet_seat(&seat, &self.qh, ());
        }
        self.seat = Some(seat);
        self.offers_seat();
    }

    /// The time of the desktop's clock (in milliseconds, as key events carry it) now.
    fn key_time(&self, now: Instant) -> u32 {
        let (time, at) = self.seat_state.key_clock;
        time.wrapping_add(now.saturating_duration_since(at).as_millis() as u32)
    }

    pub(crate) fn pointer_input(&mut self, task_id: i32, input: WindowInput) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let geometry = window.model.geometry();
        let input = input.moved(|position| window.model.on_frame(position));
        let mapped = window.pointer.handle(input, geometry);
        for event in mapped.events {
            self.input(event);
        }
    }

    /// On a desktop that has no cursor shapes to name: an arrow of our own, for every shape.
    pub(crate) fn show_arrow(&mut self) {
        if self.seat_state.arrow.is_none() {
            let surface = self.compositor.create_surface(&self.qh, -1);
            match ShmBuffer::with_format(&self.shm, &self.qh, ARROW_SIZE, Format::Argb8888) {
                Ok(mut buffer) => {
                    buffer.write(&arrow_pixels());
                    surface.attach(Some(&buffer.buffer), 0, 0);
                    surface.damage_buffer(0, 0, ARROW_SIZE.0 as i32, ARROW_SIZE.1 as i32);
                    surface.commit();
                    self.seat_state.arrow = Some((surface, buffer));
                }
                Err(_) => return,
            }
        }
        if let (Some(pointer), Some((surface, _))) = (&self.pointer, &self.seat_state.arrow) {
            pointer.set_cursor(self.seat_state.enter_serial, Some(surface), 0, 0);
        }
    }

    fn pointer_moved(&mut self, task_id: i32) {
        let position = self.seat_state.position;
        let dragged = |press: &mut BarPress| is_far(press.at, position);
        if let Some(press) = self.seat_state.bar_press.take_if(dragged) {
            if let (Some(seat), Some(window)) = (&self.seat, self.windows.get(&press.task_id)) {
                window.toplevel._move(seat, press.serial);
            }
            return;
        }
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let (x, y) = window.model.point_to_pixels(self.seat_state.position);
        // A full screen window shows its title bar while the pointer is at the top edge.
        let revealed = window.model.pointer_at(Some(y));
        let hit = if self.seat_state.pointer_in_app {
            WindowHit::Caption(CaptionHit::Client)
        } else {
            window.hit((x, y))
        };
        let hovered = match hit {
            WindowHit::Caption(CaptionHit::Button(button)) => Some(button),
            _ => None,
        };
        let mut changed = window.hover(hovered) | revealed;
        changed |= window.title_bar.hover_back(hit == WindowHit::Back);
        let content = hit == WindowHit::Caption(CaptionHit::Client);
        let shape = match (window.armed, hit) {
            // Move or Size from the window menu waits for a press: the cursor says which.
            (Some(MoveSize::Move), _) => Some(Shape::Move),
            (Some(MoveSize::Size), _) => {
                let (width, height) = window.model.to_logical(window.model.shown);
                Some(edge_shape(size_edge(
                    self.seat_state.position,
                    (f64::from(width), f64::from(height)),
                )))
            }
            (None, WindowHit::Resize(edge)) => Some(edge_shape(edge as u32)),
            // What the app has it look like.
            (None, _) if content => None,
            (None, _) => Some(Shape::Default),
        };
        let look = window.look.clone();
        self.seat_state.on_content = content;
        match shape {
            Some(shape) => self.set_shape(shape),
            None => self.set_look(look, Some(task_id)),
        }
        if changed {
            self.redraw(task_id);
        }
        if content {
            self.pointer_input(task_id, WindowInput::MouseMove { position: (x, y) });
            self.watch_drag_out(task_id, (x, y));
        } else if !self.seat_state.pointer_in_app {
            self.pointer_input(task_id, WindowInput::MouseLeave);
        }
    }

    /// Tells the session when a press of the left button has just left the window, which may
    /// carry an app's drag out of it.
    fn watch_drag_out(&mut self, task_id: i32, position: (f64, f64)) {
        let Some(window) = self.windows.get(&task_id) else {
            return;
        };
        let geometry = window.model.geometry();
        let Some(inside) = self.data_state.leave.moved(position, window.model.shown) else {
            return;
        };
        let (x, y) = geometry.to_guest(window.model.on_frame(inside));
        self.events.send(Event::DragOut {
            out: crate::drag::DragOut {
                task_id,
                x,
                y,
                tool: dsx_protocol::control::PointerTool::Mouse as i32,
                pointer_id: 0,
            },
            serial: self.data_state.press_serial,
        });
    }

    fn pointer_button(&mut self, task_id: i32, serial: u32, code: u32, down: bool) {
        self.serial = serial;
        // Move or Size from the window menu starts with this press, held; another button
        // takes it back.
        let armed = self
            .windows
            .get(&task_id)
            .is_some_and(|window| window.armed.is_some());
        if armed && down {
            if code == evdev_button::LEFT {
                let position = self.seat_state.position;
                self.start_armed(task_id, serial, position);
                self.seat_state.reset_shape();
                return;
            }
            self.disarm();
            self.seat_state.reset_shape();
        }
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let (x, y) = window.model.point_to_pixels(self.seat_state.position);
        let in_app = self.seat_state.pointer_in_app;
        let hit = if in_app {
            WindowHit::Caption(CaptionHit::Client)
        } else {
            window.hit((x, y))
        };
        if code == evdev_button::LEFT && !down {
            self.seat_state.bar_press = None;
        }
        // The title bar's key map cells act on the left button's release, and neither move the
        // window nor reach the app.
        if code == evdev_button::LEFT && !in_app {
            if let Some(cell) = window.key_map_cell_at(x, y) {
                if !down {
                    self.key_map_caption_click(task_id, cell);
                }
                return;
            }
        }
        // A button the app's key map works touches the game instead of reaching it, pressed in
        // the app; its release is the map's wherever it comes.
        if (hit == WindowHit::Caption(CaptionHit::Client) || !down)
            && self.key_map_mouse(task_id, code, down)
        {
            return;
        }
        // A press on the edge or the title bar hands the pointer to the desktop (a move, a
        // resize, the window menu), which takes the keys and buttons before the map sees them.
        if down
            && matches!(
                hit,
                WindowHit::Resize(_) | WindowHit::Caption(CaptionHit::Caption)
            )
        {
            self.key_map_ended(task_id, MapEnd::SystemLoop);
        }
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let left = code == evdev_button::LEFT;
        let right = code == evdev_button::RIGHT;
        // A press on the back arrow that ends elsewhere sends nothing.
        if left && !down && hit != WindowHit::Back && self.seat_state.pressed_back {
            self.seat_state.pressed_back = false;
            if window.title_bar.press_back(false) {
                self.redraw(task_id);
            }
            return;
        }
        match hit {
            WindowHit::Caption(CaptionHit::Client) => {
                // A press in the app takes away a title bar a touch brought out.
                if down && window.model.press_in_app() {
                    self.redraw(task_id);
                }
                let Some(window) = self.windows.get_mut(&task_id) else {
                    return;
                };
                if left {
                    self.data_state.leave.pressed(down);
                    if down {
                        self.data_state.press_serial = serial;
                    }
                }
                if down {
                    self.seat_state.pressed = Some((task_id, serial));
                }
                if let Some(button) = mouse_button(code) {
                    let input = WindowInput::MouseButton {
                        button,
                        down,
                        position: window.model.on_frame((x, y)),
                    };
                    let geometry = window.model.geometry();
                    let mapped = window.pointer.handle(input, geometry);
                    self.seat_state.pointer_in_app = window.pointer.buttons() != 0;
                    for event in mapped.events {
                        self.input(event);
                    }
                }
            }
            WindowHit::Resize(edge) if left && down => {
                if let (Some(seat), Ok(edge)) = (&self.seat, ResizeEdge::try_from(edge as u32)) {
                    window.toplevel.resize(seat, serial, edge);
                }
            }
            WindowHit::Caption(CaptionHit::Caption) if down => {
                let Some(seat) = self.seat.clone() else {
                    return;
                };
                if left {
                    let at = self.seat_state.position;
                    let double = window.clicked_again(at);
                    if window.model.desktop_app {
                        // The window moves once the pointer goes on with the press: a click
                        // alone is not a move, which some desktops act on.
                        if double {
                            window.toggle_maximized();
                        } else {
                            self.seat_state.bar_press = Some(BarPress {
                                task_id,
                                serial,
                                at,
                            });
                        }
                    } else if double {
                        if window.model.states.maximized {
                            window.toplevel.unset_maximized();
                        } else {
                            window.toplevel.set_maximized();
                        }
                    } else {
                        window.toplevel._move(&seat, serial);
                    }
                } else if right {
                    self.window_menu_at_pointer(task_id, serial);
                }
            }
            WindowHit::Caption(CaptionHit::Button(button)) if left => {
                if down {
                    self.seat_state.pressed_button = Some(button);
                    window.caption.pressed = Some(button);
                } else {
                    window.caption.pressed = None;
                    if self.seat_state.pressed_button.take() == Some(button) {
                        self.caption_button_clicked(task_id, button);
                    }
                }
                self.redraw(task_id);
            }
            // The icon's cell opens the window menu below itself, as a caption icon does.
            WindowHit::WindowMenu if left && down => {
                if let Some(place) = below_icon(&window.model) {
                    if !self.open_menu(task_id, place, serial) {
                        self.desktop_window_menu(task_id, serial);
                    }
                }
            }
            // While the task can go back, the cell is the back arrow: a click sends Back.
            WindowHit::Back if left => {
                if down {
                    self.seat_state.pressed_back = true;
                    window.title_bar.press_back(true);
                    self.redraw(task_id);
                } else {
                    window.title_bar.press_back(false);
                    let clicked = std::mem::take(&mut self.seat_state.pressed_back);
                    self.redraw(task_id);
                    if clicked {
                        let time = self.key_time(Instant::now());
                        self.send_back(task_id, time);
                    }
                }
            }
            // A right click on the icon's cell opens the window menu too, as on the band.
            WindowHit::WindowMenu | WindowHit::Back if right && down => {
                self.window_menu_at_pointer(task_id, serial);
            }
            _ => {
                if !down {
                    self.seat_state.pressed_button = None;
                }
            }
        }
    }

    /// A finger or a pen went down at `at` (logical units of the window) on the frame of a
    /// desktop app's window, where `hit` says. It takes the window at once, since it hovers over
    /// nothing first.
    fn frame_touched(&mut self, task_id: i32, serial: u32, at: (f64, f64), hit: WindowHit) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        match hit {
            WindowHit::Caption(CaptionHit::Caption) => {
                if window.clicked_again(at) {
                    window.toggle_maximized();
                } else if let Some(seat) = &self.seat {
                    window.toplevel._move(seat, serial);
                }
            }
            WindowHit::Caption(CaptionHit::Button(button)) => {
                self.caption_button_clicked(task_id, button)
            }
            WindowHit::Resize(edge) => {
                if let (Some(seat), Ok(edge)) = (&self.seat, ResizeEdge::try_from(edge as u32)) {
                    window.toplevel.resize(seat, serial, edge);
                }
            }
            WindowHit::WindowMenu => {
                if let Some(place) = below_icon(&window.model) {
                    if !self.open_menu(task_id, place, serial) {
                        self.desktop_window_menu_at(task_id, serial, desktop_menu_point(place));
                    }
                }
            }
            WindowHit::Caption(_) | WindowHit::Back => {}
        }
    }

    /// The part of a desktop app's window at `at` (logical units of the window) that is its
    /// frame and not its app's; `None` elsewhere, and for any other window. `edges` is whether
    /// what points there sizes a window.
    fn frame_at(&self, task_id: i32, at: (f64, f64), edges: bool) -> Option<WindowHit> {
        let window = self.windows.get(&task_id)?;
        if !window.model.desktop_app {
            return None;
        }
        match window.hit(window.model.point_to_pixels(at)) {
            WindowHit::Caption(CaptionHit::Client) => None,
            WindowHit::Resize(_) if !edges => {
                let on_bar = at.1 < f64::from(window.content_top);
                on_bar.then_some(WindowHit::Caption(CaptionHit::Caption))
            }
            hit => Some(hit),
        }
    }

    /// Does what a click on a caption button of the window does.
    fn caption_button_clicked(&mut self, task_id: i32, button: CaptionButton) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        match button {
            // In full screen the middle button leaves it, as F11 does.
            CaptionButton::Maximize if window.model.is_full_screen() => {
                self.toggle_fullscreen(task_id)
            }
            CaptionButton::Minimize => window.toplevel.set_minimized(),
            CaptionButton::Maximize if window.model.states.maximized => {
                window.toplevel.unset_maximized()
            }
            CaptionButton::Maximize => window.toplevel.set_maximized(),
            CaptionButton::Close => self.report(FromHost::Closed { task_id }),
        }
    }

    /// The caption button under a touch at `position` (pixels of the window) on a full screen
    /// window whose title bar shows, so a computer without a keyboard reaches minimize and
    /// close once a swipe from the top brought the bar out.
    fn full_screen_button_at(&self, task_id: i32, (x, y): (f64, f64)) -> Option<CaptionButton> {
        let window = self.windows.get(&task_id)?;
        if !window.model.is_full_screen() || !window.model.has_caption() {
            return None;
        }
        let layout = window.model.caption_layout();
        match window_hit(
            &layout,
            window.model.shown,
            0,
            x as i32,
            y as i32,
            &window.title_bar,
        ) {
            WindowHit::Caption(CaptionHit::Button(button)) => Some(button),
            _ => None,
        }
    }

    /// A touch on a task window, at `time` milliseconds. In a full screen window with the
    /// title bar hidden, a touch dragged down from the top edge brings it out as Alt does on
    /// the other hosts, and is cancelled in the app; every other touch goes to the app.
    fn task_touch(&mut self, task_id: i32, input: WindowInput, time: u32) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let (step, revealed) = window.model.touch(input, time);
        if revealed {
            self.redraw(task_id);
        }
        match step {
            SwipeStep::Deliver(input) | SwipeStep::Reveal(input) => self.contact(task_id, input),
            SwipeStep::Drop => {}
        }
    }

    /// Opens the window menu where the pointer is, from the press `serial`; the desktop's own
    /// window menu where the window cannot draw its own.
    fn window_menu_at_pointer(&mut self, task_id: i32, serial: u32) {
        let (x, y) = self.seat_state.position;
        if !self.open_menu(task_id, MenuPlace::At(x as i32, y as i32), serial) {
            self.desktop_window_menu(task_id, serial);
        }
    }

    /// The desktop's own window menu, at the pointer.
    fn desktop_window_menu(&mut self, task_id: i32, serial: u32) {
        let (x, y) = self.seat_state.position;
        self.desktop_window_menu_at(task_id, serial, (x as i32, y as i32));
    }

    /// The desktop's own window menu at `at` (logical units in the window), from the input
    /// event `serial`. A desktop that has no window menu, or takes no such serial, shows
    /// nothing; Wayland gives the window no word of it.
    pub(crate) fn desktop_window_menu_at(&mut self, task_id: i32, serial: u32, at: (i32, i32)) {
        if let (Some(seat), Some(window)) = (&self.seat, self.windows.get(&task_id)) {
            // The desktop takes the place on the window's own surface.
            let y = at.1 - window.content_top;
            window.toplevel.show_window_menu(seat, serial, at.0, y);
        }
    }

    /// Alt+Space: the window menu below the icon's cell, as the system menu opens on Windows,
    /// from the key's `serial`; the desktop's own where the window cannot draw its own (full
    /// screen, or no Pango).
    fn window_menu_from_key(&mut self, task_id: i32, serial: u32) {
        let Some(window) = self.windows.get(&task_id) else {
            return;
        };
        let place = below_icon(&window.model)
            .filter(|_| window.model.has_caption())
            .unwrap_or(MenuPlace::At(0, 0));
        if !self.open_menu(task_id, place, serial) {
            self.desktop_window_menu_at(task_id, serial, desktop_menu_point(place));
        }
    }

    /// Sends the task Back, pressed and released, through the window's keys as any key goes,
    /// as the back arrow in the title bar does.
    pub(crate) fn send_back(&mut self, task_id: i32, time_ms: u32) {
        self.send_key(task_id, keycode::BACK, true, time_ms);
        self.send_key(task_id, keycode::BACK, false, time_ms);
    }

    /// Does what a click on a title bar button does, for an accessibility client that
    /// activated the button. Back goes only while the title bar shows the back arrow.
    pub fn title_bar_action(
        &mut self,
        task_id: i32,
        action: crate::compositor::drawn_title_bar::TitleAction,
    ) {
        use crate::compositor::drawn_title_bar::TitleAction;
        if let TitleAction::KeyMap(cell) = action {
            // Only while the band shows the cells, as a click finds them.
            let shown = self.windows.get(&task_id).is_some_and(|window| {
                window.key_map_caption.is_some() && !window.title_bar.app_drawn
            });
            if shown {
                self.key_map_caption_click(task_id, cell);
            }
            return;
        }
        let Some(window) = self.windows.get(&task_id) else {
            return;
        };
        match action {
            TitleAction::Back => {
                if window.title_bar.back {
                    let time = self.key_time(Instant::now());
                    self.send_back(task_id, time);
                }
            }
            TitleAction::Minimize => window.toplevel.set_minimized(),
            TitleAction::Maximize => window.toplevel.set_maximized(),
            TitleAction::Restore => window.toplevel.unset_maximized(),
            TitleAction::Close => self.report(FromHost::Closed { task_id }),
            // Pressed above, before the window was borrowed.
            TitleAction::KeyMap(_) => {}
        }
    }

    fn key(&mut self, serial: u32, time: u32, code: u32, down: bool) {
        self.serial = serial;
        // The release of the key that opened the window menu goes nowhere.
        if self.seat_state.swallow_release == Some(code) {
            self.seat_state.swallow_release = None;
            if !down {
                return;
            }
        }
        // A widget's menu, or a widget being edited, takes the keyboard.
        if self.widget_key(code, down) {
            return;
        }
        // The window menu takes the keyboard while it is open.
        if self.menu.is_some() {
            if down {
                self.menu_key(serial, code);
            } else if types_itself() {
                // One the app has down comes up all the same.
                self.key_at(code, false);
            }
            return;
        }
        let Some(task_id) = self.seat_state.keyboard_focus else {
            return;
        };
        if down {
            // A key takes back Move or Size armed from the window menu.
            if self.windows.values().any(|window| window.armed.is_some()) {
                self.disarm();
                self.seat_state.reset_shape();
            }
        }
        if types_itself() {
            // Every key is the app's, by its place; the guest repeats it as the layout says.
            self.key_at(code, down);
            return;
        }
        if code == evdev_key::F11 && down {
            self.toggle_fullscreen(task_id);
            return;
        }
        let (alt, ctrl) = match self.xkb.as_ref() {
            Some(xkb) => (xkb.alt(), xkb.ctrl()),
            None => (false, false),
        };
        if down && opens_window_menu(code, alt, ctrl) {
            self.seat_state.swallow_release = Some(code);
            self.window_menu_from_key(task_id, serial);
            return;
        }
        self.seat_state.key_clock = (time, Instant::now());
        let repeated = self.seat_state.repeat.as_ref().map(|(key, _, _)| *key);
        if !down && repeated == Some(code) {
            self.seat_state.repeat = None;
        }
        // A key the app's key map takes (or a shortcut of the map, or any key while its editor
        // is open) never types or reaches the app, and is not repeated.
        // While the key map's editor types a control's name, the key's text goes into it.
        if down && self.key_map_naming(task_id) {
            if let Some(Typed::Text(text)) = self.xkb.as_mut().map(|xkb| xkb.press(code)) {
                self.key_map_typed(task_id, &text);
            }
        }
        if let Some(key_code) = guest_key(code) {
            if self.key_map_key(task_id, key_code, down) {
                if repeated == Some(code) {
                    self.seat_state.repeat = None;
                }
                return;
            }
        }
        if down {
            let typed = self.xkb.as_mut().map(|xkb| xkb.press(code));
            match typed {
                Some(Typed::Text(text)) => {
                    let events = match self.windows.get_mut(&task_id) {
                        Some(window) => window.ime.typed(&text),
                        None => return,
                    };
                    for event in events {
                        self.input(event);
                    }
                    self.start_repeat(code, Repeating::Text(text));
                    return;
                }
                Some(Typed::Composing) => return,
                Some(Typed::Nothing) | None => {}
            }
        }
        let Some(key_code) = guest_key(code) else {
            return;
        };
        self.send_key(task_id, key_code, down, time);
        if down && crate::keys::meta::of_modifier(key_code) == 0 {
            self.start_repeat(code, Repeating::Key(key_code));
        }
    }

    /// Tells a guest that types with the keyboard itself that the key at `code` went down or came
    /// up in the window that has the keyboard, once for each.
    fn key_at(&mut self, code: u32, down: bool) {
        let Some(task_id) = self.seat_state.keyboard_focus else {
            return;
        };
        if self.seat_state.held_keys.follow(code, down) {
            self.input(InputEvent::Seat(SeatInput::Key {
                task_id,
                code,
                down,
                caps_lock: self.seat_state.locks & meta::CAPS_LOCK_ON != 0,
                num_lock: self.seat_state.locks & meta::NUM_LOCK_ON != 0,
            }));
        }
    }

    /// Tells a guest that types with the keyboard itself what the user's layout types, when that
    /// is news.
    fn layout_changed(&mut self) {
        if !types_itself() {
            return;
        }
        let Some(xkb) = &self.xkb else { return };
        let layout = SeatLayout {
            keys: xkb.layout_keys(self.seat_state.group),
            repeat_delay_ms: self.seat_state.repeat_delay.max(0) as u32,
            repeat_rate: self.seat_state.repeat_rate.max(0) as u32,
        };
        if layout.keys.is_empty() || self.seat_state.layout.as_ref() == Some(&layout) {
            return;
        }
        self.seat_state.layout = Some(layout.clone());
        // The keyboard is the user's, and of no one window.
        let task_id = self.seat_state.keyboard_focus.unwrap_or(0);
        (self.events).send(Event::Input(InputEvent::Seat(SeatInput::Layout {
            task_id,
            layout,
        })));
    }

    fn send_key(&mut self, task_id: i32, key_code: u32, down: bool, time_ms: u32) {
        let locks = self.seat_state.locks;
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let event = window.keys.handle(KeyInput {
            key_code,
            down,
            locks,
            time_ms,
        });
        if let Some(event) = event {
            self.input(event);
        }
    }

    fn start_repeat(&mut self, code: u32, what: Repeating) {
        if self.seat_state.repeat_rate <= 0 {
            self.seat_state.repeat = None;
            return;
        }
        let delay = Duration::from_millis(self.seat_state.repeat_delay.max(0) as u64);
        self.seat_state.repeat = Some((code, what, Instant::now() + delay));
    }

    /// When the held key repeats next; `None` while no key repeats.
    pub(crate) fn repeat_next(&self) -> Option<Instant> {
        self.seat_state.repeat.as_ref().map(|(_, _, at)| *at)
    }

    /// Repeats the held key, at the rate the desktop asks for.
    pub(crate) fn repeat_due(&mut self, now: Instant) {
        let Some((code, what, at)) = self.seat_state.repeat.clone() else {
            return;
        };
        if now < at {
            return;
        }
        let Some(task_id) = self.seat_state.keyboard_focus else {
            self.seat_state.repeat = None;
            return;
        };
        let interval = Duration::from_millis(1000 / self.seat_state.repeat_rate.max(1) as u64);
        self.seat_state.repeat = Some((code, what.clone(), now + interval));
        match what {
            Repeating::Text(text) => {
                let events = match self.windows.get_mut(&task_id) {
                    Some(window) => window.ime.typed(&text),
                    None => return,
                };
                for event in events {
                    self.input(event);
                }
            }
            Repeating::Key(key_code) => {
                let time = self.key_time(now);
                self.send_key(task_id, key_code, true, time);
            }
        }
    }

    /// Lets go of what the seat no longer has: the user took a mouse, a keyboard or a touch
    /// screen away, which ends what it was doing in the windows.
    fn capabilities_lost(&mut self, has: wl_seat::Capability) {
        if !has.contains(wl_seat::Capability::Pointer) {
            if let Some(pointer) = self.pointer.take() {
                self.pointer_left();
                if let Some(device) = self.cursor_device.take() {
                    device.destroy();
                }
                self.drop_held_pointer();
                if pointer.version() >= 3 {
                    pointer.release();
                }
            }
        }
        if !has.contains(wl_seat::Capability::Keyboard) {
            if let Some(keyboard) = self.keyboard.take() {
                self.widget_keyboard_leave();
                self.keyboard_left();
                if keyboard.version() >= 3 {
                    keyboard.release();
                }
            }
        }
        if !has.contains(wl_seat::Capability::Touch) {
            if let Some(touch) = self.touch.take() {
                self.touches_cancelled();
                if touch.version() >= 3 {
                    touch.release();
                }
            }
        }
    }

    /// The place of the pointer in its window, from the one on the surface it is on. The title
    /// bar may have come or gone above the app's since the pointer entered.
    fn pointer_in_window(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let on = (self.seat_state.pointer_focus).zip(self.seat_state.surface.as_ref());
        let (left, top) = on.map_or((0.0, 0.0), |(task_id, surface)| {
            self.surface_offset(task_id, surface)
        });
        (x + left, y + top)
    }

    /// The pointer left the surface it was on.
    fn pointer_left(&mut self) {
        self.seat_state.surface = None;
        self.seat_state.bar_press = None;
        if std::mem::take(&mut self.seat_state.on_menu) {
            self.menu_pointer_left();
            return;
        }
        if self.widget_pointer_leave() {
            return;
        }
        if self.key_map_has_pointer() {
            self.key_map_pointer_left();
            return;
        }
        if let Some(task_id) = self.seat_state.pointer_focus.take() {
            // A mapped button held as the pointer leaves will not be heard coming up here: the
            // touches it holds lift.
            if self.key_map_holds_mouse(task_id) {
                self.key_map_ended(task_id, MapEnd::MouseLost);
            }
            self.key_map_pointer_at(task_id, None);
            if let Some(window) = self.windows.get_mut(&task_id) {
                let caption = window.hover(None);
                let back = window.title_bar.hover_back(false);
                // A full screen window's title bar goes with the pointer.
                let hidden = window.model.pointer_at(None);
                if caption || back || hidden {
                    self.redraw(task_id);
                }
            }
            // An app that drags keeps its press until the drag is over.
            if !self.app_drags() {
                self.press_taken(task_id);
            }
        }
    }

    /// The pointer is not in the window any more. A button that is down there is not heard coming
    /// up: the desktop took the pointer, as for a move of the window.
    pub(crate) fn press_taken(&mut self, task_id: i32) {
        if super::desktop_names().guest_model.follows_windows {
            self.pointer_input(task_id, WindowInput::CaptureLost);
            self.seat_state.pointer_in_app = false;
        }
        self.pointer_input(task_id, WindowInput::MouseLeave);
    }

    /// The desktop took the user's fingers for itself, or the touch screen is gone.
    fn touches_cancelled(&mut self) {
        self.widget_touch_cancel();
        if let Some((_, task_id, _, _)) = self.seat_state.band_touch.take() {
            if let Some(window) = self.windows.get_mut(&task_id) {
                window.caption.pressed = None;
            }
            self.redraw(task_id);
        }
        let touches: Vec<_> = self.seat_state.touches.drain().collect();
        for (id, (task_id, position, _)) in touches {
            // A cancel ends the contact whatever the time.
            self.task_touch(task_id, touch(id, ContactPhase::Cancel, position), 0);
        }
    }

    fn keyboard_left(&mut self) {
        self.seat_state.repeat = None;
        for code in self.seat_state.held_keys.clone().let_go() {
            self.key_at(code, false);
        }
        let Some(task_id) = self.seat_state.keyboard_focus.take() else {
            return;
        };
        // The keys' releases go to another window now: the map's touches lift.
        self.key_map_ended(task_id, MapEnd::FocusLost);
        let time = self.key_time(Instant::now());
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let mut events: Vec<crate::input::InputEvent> = window
            .keys
            .release_all(time)
            .into_iter()
            .map(Into::into)
            .collect();
        events.extend(window.ime.leave().into_iter().map(Into::into));
        for event in events {
            self.input(event);
        }
    }

    /// Gives the input method the guest's focused editor in the window that has the keyboard:
    /// its surrounding text and its content type, or turns the input method off where no
    /// editor takes text, so keys reach a game as keys.
    pub(crate) fn describe_editor(&mut self, task_id: i32) {
        if self.seat_state.keyboard_focus != Some(task_id) {
            return;
        }
        let Some(text_input) = self.text_input.clone() else {
            return;
        };
        // A control's name typed in the key map editor takes the input method from the app's.
        let name = self.key_map_name_editor(task_id).map(|(editor, _)| editor);
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let Some(kind) = name
            .as_ref()
            .or(window.ime.editor())
            .map(|editor| editor.kind)
        else {
            return;
        };
        if !kind.takes_text() {
            if self.text_input_enabled {
                text_input.disable();
                text_input.commit();
                self.text_input_enabled = false;
            }
            return;
        }
        // Enabling resets the input method's state, so it is done once, not per change.
        let enabled_now = !self.text_input_enabled;
        if enabled_now {
            text_input.enable();
            self.text_input_enabled = true;
        }
        let surrounding = match &name {
            Some(name) => window.ime.surrounding_of(name),
            None => window.ime.surrounding(),
        };
        if let Some(surrounding) = surrounding {
            text_input.set_surrounding_text(
                surrounding.text,
                surrounding.cursor,
                surrounding.anchor,
            );
            text_input.set_text_change_cause(if name.is_some() || window.ime.is_composing() {
                ChangeCause::InputMethod
            } else {
                ChangeCause::Other
            });
        }
        let (hint, purpose) = crate::input::text_input_v3::content_type(kind);
        text_input.set_content_type(
            ContentHint::from_bits_truncate(hint),
            ContentPurpose::try_from(purpose).unwrap_or(ContentPurpose::Normal),
        );
        text_input.commit();
        if enabled_now {
            self.place_input_method(task_id);
        }
    }

    /// Puts the input method's windows beside the cursor of the guest's focused editor.
    pub(crate) fn place_input_method(&mut self, task_id: i32) {
        let caret = self
            .key_map_name_editor(task_id)
            .map(|(_, caret)| caret)
            .map(|caret| {
                caret.map(|r| ImeCursor {
                    left: r[0].floor() as i32,
                    top: r[1].floor() as i32,
                    right: r[2].ceil() as i32,
                    bottom: r[3].ceil() as i32,
                })
            });
        let (Some(text_input), Some(window)) = (&self.text_input, self.windows.get(&task_id))
        else {
            return;
        };
        // The app's editor is where the window shows the frame; the key map's is the window's.
        let editor = (window.ime_cursor).map(|cursor| window.model.ime_cursor(cursor));
        let Some(cursor) = caret.unwrap_or(editor) else {
            return;
        };
        let model = &window.model;
        let (left, top) = model.place_to_logical((cursor.left, cursor.top));
        let size = (cursor.right - cursor.left, cursor.bottom - cursor.top);
        let (width, height) = model.place_to_logical(size);
        let top = top - window.content_top;
        text_input.set_cursor_rectangle(left, top, width.max(1), height.max(1));
        text_input.commit();
    }

    fn contact(&mut self, task_id: i32, input: WindowInput) {
        self.pointer_input(task_id, input);
    }

    /// Whether the frame of a desktop app's window has the pen, which is at `at` in it: a pen
    /// takes the title bar as a finger does, and an edge as the mouse does, and lights the
    /// title bar's buttons while it hovers.
    fn pen_on_frame(&mut self, task_id: i32, pen: &PenFrame, at: (f64, f64)) -> bool {
        if pen.was_down {
            let has = self.seat_state.pen.in_frame;
            self.seat_state.pen.in_frame &= pen.down;
            return has;
        }
        let begins = pen.phase == ContactPhase::Down;
        let hit = (self.frame_at(task_id, at, begins)).filter(|_| !pen.left);
        let button = match hit {
            Some(WindowHit::Caption(CaptionHit::Button(button))) if !begins => Some(button),
            _ => None,
        };
        if let Some(window) = self.windows.get_mut(&task_id) {
            if window.model.desktop_app && window.hover(button) {
                self.redraw(task_id);
            }
        }
        let on_bar = (self.seat_state.pen.surface.as_ref())
            .is_some_and(|surface| self.is_caption(task_id, surface));
        if let Some(hit) = hit.filter(|_| begins) {
            self.seat_state.pen.in_frame = true;
            let serial = self.serial;
            self.frame_touched(task_id, serial, at, hit);
            return true;
        }
        on_bar
            && self
                .windows
                .get(&task_id)
                .is_some_and(|w| w.model.desktop_app)
    }

    fn pen_frame(&mut self) {
        // A pen on a widget presses it as a finger does.
        if let Some(widget_id) = self.seat_state.pen.widget {
            let pen = self.seat_state.pen.tool.frame();
            if pen.left {
                self.seat_state.pen.widget = None;
            }
            self.widget_pen(widget_id, pen.position, (pen.down, pen.was_down), pen.left);
            return;
        }
        let Some(task_id) = self.seat_state.pen.task else {
            return;
        };
        let pen = self.seat_state.pen.tool.frame();
        let offset = (self.seat_state.pen.surface.as_ref())
            .map_or((0.0, 0.0), |surface| self.surface_offset(task_id, surface));
        let at = (pen.position.0 + offset.0, pen.position.1 + offset.1);
        if pen.left {
            self.seat_state.pen.task = None;
        }
        if self.pen_on_frame(task_id, &pen, at) {
            return;
        }
        let Some(window) = self.windows.get(&task_id) else {
            return;
        };
        let position = window.model.point_to_pixels(at);
        if pen.phase == ContactPhase::Down {
            self.seat_state.pressed = Some((task_id, self.serial));
        }
        self.contact(
            task_id,
            WindowInput::Contact {
                tool: pen.tool,
                pointer_id: 0,
                phase: pen.phase,
                position,
                pressure: pen.pressure,
                buttons: pen.buttons,
                tilt: pen.tilt,
            },
        );
    }
}

impl super::Window {
    /// Whether a click on the title bar at `at` is the second of a double click.
    fn clicked_again(&mut self, at: (f64, f64)) -> bool {
        let now = Instant::now();
        let before = self.last_caption_click.replace((now, at));
        let double = before.is_some_and(|(when, where_)| {
            now.duration_since(when) < DOUBLE_CLICK
                && !(self.model.desktop_app && is_far(where_, at))
        });
        if double && self.model.desktop_app {
            // A third click is a first one again.
            self.last_caption_click = None;
        }
        double
    }

    /// A double click on the title bar of a desktop app's window.
    fn toggle_maximized(&self) {
        if !self.model.resizable {
            return;
        }
        if self.model.states.maximized {
            self.toplevel.unset_maximized();
        } else {
            self.toplevel.set_maximized();
        }
    }
}

/// The size of the fallback arrow cursor, in pixels.
const ARROW_SIZE: (u32, u32) = (12, 19);

/// The fallback arrow: black, outlined in white, pointing up and left, as premultiplied
/// `ARGB8888` (blue, green, red, alpha in memory).
fn arrow_pixels() -> Vec<u8> {
    let (width, height) = (ARROW_SIZE.0 as i32, ARROW_SIZE.1 as i32);
    // The arrow's outline: each row's last column inside it.
    let inside = |x: i32, y: i32| -> bool {
        if !(0..height).contains(&y) || x < 0 {
            return false;
        }
        match y {
            0..=11 => x <= y,
            12 => x <= 7,
            _ => {
                let from = (y - 13) / 2 + 4;
                (from..=from + 2).contains(&x)
            }
        }
    };
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let pixel: [u8; 4] = if !inside(x, y) {
                [0, 0, 0, 0]
            } else if !inside(x - 1, y)
                || !inside(x + 1, y)
                || !inside(x, y - 1)
                || !inside(x, y + 1)
            {
                [0xff, 0xff, 0xff, 0xff]
            } else {
                [0, 0, 0, 0xff]
            };
            pixels.extend_from_slice(&pixel);
        }
    }
    pixels
}

/// Below the icon's cell of the title bar, where a window's menu opens; `None` without one.
fn below_icon(model: &Toplevel) -> Option<MenuPlace> {
    let (left, top, width, height) = model.caption_layout().icon_cell()?;
    let (left, top) = model.place_to_logical((left, top));
    let (width, height) = model.to_logical((width, height));
    Some(MenuPlace::Below(left, top, width, height))
}

/// The cursor for resizing by `edge` (`xdg_toplevel` numbering).
fn edge_shape(edge: u32) -> Shape {
    match edge {
        1 => Shape::NResize,
        2 => Shape::SResize,
        4 => Shape::WResize,
        8 => Shape::EResize,
        5 => Shape::NwResize,
        9 => Shape::NeResize,
        6 => Shape::SwResize,
        10 => Shape::SeResize,
        _ => Shape::Default,
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        state.capabilities_lost(capabilities);
        if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
            let pointer = seat.get_pointer(qh, ());
            if let Some(manager) = &state.cursor_shapes {
                state.cursor_device = Some(manager.get_pointer(&pointer, qh, ()));
            }
            state.pointer = Some(pointer);
            // A window that holds the pointer holds the new mouse's.
            if let Some(task_id) = state.locked_task() {
                state.hold_pointer(task_id);
            }
        }
        if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
            state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
        if capabilities.contains(wl_seat::Capability::Touch) && state.touch.is_none() {
            state.touch = Some(seat.get_touch(qh, ()));
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                state.seat_state.enter_serial = serial;
                state.seat_state.reset_shape();
                if surface.data::<MenuSurface>().is_some() {
                    state.seat_state.pointer_focus = None;
                    state.seat_state.on_menu = true;
                    state.seat_state.menu_position = (surface_x, surface_y);
                    state.set_shape(Shape::Default);
                    state.menu_pointer((surface_x, surface_y));
                    return;
                }
                if state.widget_pointer_enter(&surface, (surface_x, surface_y)) {
                    state.seat_state.pointer_focus = None;
                    return;
                }
                // The key map's editor over a game takes the pointer while it is open.
                if let Some(task_id) = state.key_map_overlay_of(&surface) {
                    state.seat_state.pointer_focus = None;
                    state.set_shape(Shape::Default);
                    state.key_map_pointer(task_id, (surface_x, surface_y));
                    return;
                }
                state.seat_state.pointer_focus = task_of(&surface);
                // A window that holds the pointer for a pointer capture keeps it hidden, and
                // the app hears no hover.
                if state.seat_state.pointer_focus.is_some()
                    && state.locked_task() == state.seat_state.pointer_focus
                {
                    state.hide_locked_pointer();
                    return;
                }
                state.seat_state.surface = Some(surface);
                state.seat_state.position = state.pointer_in_window((surface_x, surface_y));
                if let Some(task_id) = state.seat_state.pointer_focus {
                    state.pointer_moved(task_id);
                }
            }
            wl_pointer::Event::Leave { .. } => state.pointer_left(),
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if state.seat_state.on_menu {
                    state.seat_state.menu_position = (surface_x, surface_y);
                    state.menu_pointer((surface_x, surface_y));
                    return;
                }
                if state.widget_pointer_motion((surface_x, surface_y)) {
                    return;
                }
                if let Some((task_id, _)) = state.key_maps_pointer_on() {
                    state.key_map_pointer(task_id, (surface_x, surface_y));
                    return;
                }
                // A locked pointer stands still; its motion comes as relative motion.
                if state.locked_task().is_some() {
                    return;
                }
                state.seat_state.position = state.pointer_in_window((surface_x, surface_y));
                if let Some(task_id) = state.seat_state.pointer_focus {
                    let position = state.seat_state.position;
                    state.key_map_pointer_at(task_id, Some(position));
                    state.pointer_moved(task_id);
                }
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: WEnum::Value(button_state),
                ..
            } => {
                let down = button_state == wl_pointer::ButtonState::Pressed;
                // While a window holds the pointer for the key map's mouse view, the buttons
                // the map works touch the game, and the others go nowhere: the pointer is
                // hidden.
                if let Some(task_id) = state
                    .locked_task()
                    .filter(|task_id| state.view_has_mouse(*task_id))
                {
                    state.serial = serial;
                    state.key_map_mouse(task_id, button, down);
                    return;
                }
                // While a window holds the pointer for a pointer capture, its buttons are the
                // app's capture's, never the title bar's or the window's.
                if let Some(task_id) = state.locked_task() {
                    state.serial = serial;
                    if let Some(pressed) = mouse_button(button) {
                        state.locked_raw(task_id, RawMouse::button(pressed, down));
                    }
                    return;
                }
                if state.seat_state.on_menu {
                    state.serial = serial;
                    let position = state.seat_state.menu_position;
                    state.menu_button(serial, position, down);
                    return;
                }
                state.serial = serial;
                if state.widget_pointer_button(serial, button, down) {
                    return;
                }
                if state.key_map_has_pointer() {
                    state.key_map_button(serial, button, down);
                    return;
                }
                if let Some(task_id) = state.seat_state.pointer_focus {
                    state.pointer_button(task_id, serial, button, down);
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => state.seat_state.scroll.continuous(axis_index(axis), value),
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
                // From version 8 on the wheel says its parts of a notch instead.
            } if pointer.version() < 8 => state
                .seat_state
                .scroll
                .value120(axis_index(axis), discrete * 120),
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => state.seat_state.scroll.value120(axis_index(axis), value120),
            wl_pointer::Event::Frame => {
                let Some(notches) = state.seat_state.scroll.take() else {
                    return;
                };
                if let Some(task_id) = state.locked_task() {
                    state.locked_raw(
                        task_id,
                        RawMouse {
                            wheel: notches,
                            ..RawMouse::default()
                        },
                    );
                    return;
                }
                if state.widget_wheel(notches) {
                    return;
                }
                // The editor over a window gives the wheel to the selected control.
                if let Some((task_id, _)) = state.key_maps_pointer_on() {
                    state.key_map_wheel(task_id, notches.1);
                    return;
                }
                let Some(task_id) = state.seat_state.pointer_focus else {
                    return;
                };
                // A control bound to the wheel takes it from the app.
                if state.key_map_wheel(task_id, notches.1) {
                    return;
                }
                let Some(window) = state.windows.get(&task_id) else {
                    return;
                };
                let position = window.model.point_to_pixels(state.seat_state.position);
                state.pointer_input(task_id, WindowInput::Wheel { position, notches });
            }
            _ => {}
        }
    }
}

/// A finger of the user's as the window's input.
fn touch(id: i32, phase: ContactPhase, position: (f64, f64)) -> WindowInput {
    WindowInput::Contact {
        tool: PointerTool::Touch,
        pointer_id: id as u32,
        phase,
        position,
        pressure: None,
        buttons: 0,
        tilt: (0.0, 0.0),
    }
}

fn axis_index(axis: wl_pointer::Axis) -> u32 {
    match axis {
        wl_pointer::Axis::HorizontalScroll => 1,
        _ => 0,
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                if let Some(xkb) = state.xkb.as_mut() {
                    xkb.set_keymap(fd, size);
                }
                state.layout_changed();
            }
            wl_keyboard::Event::Enter {
                serial,
                surface,
                keys,
            } => {
                state.serial = serial;
                state.seat_state.keyboard_focus = task_of(&surface);
                state.widget_keyboard_enter(&surface);
                state.data_focus_changed();
                if types_itself() {
                    // What is held already was typed elsewhere, all but the keys that change
                    // what the next one means.
                    let held = keys.chunks_exact(4).filter_map(|key| key.try_into().ok());
                    for code in held.map(u32::from_ne_bytes) {
                        if guest_key(code).is_some_and(|key| meta::of_modifier(key) != 0) {
                            state.key_at(code, true);
                        }
                    }
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                state.widget_keyboard_leave();
                state.keyboard_left();
            }
            wl_keyboard::Event::Key {
                serial,
                time,
                key,
                state: WEnum::Value(key_state),
            } => {
                let down = key_state == wl_keyboard::KeyState::Pressed;
                state.key(serial, time, key, down);
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                let (caps, num) = match state.xkb.as_mut() {
                    Some(xkb) => {
                        xkb.modifiers(mods_depressed, mods_latched, mods_locked, group);
                        xkb.lock_masks()
                    }
                    None => (keymap::XKB_LOCK_MASK, keymap::XKB_MOD2_MASK),
                };
                state.seat_state.locks = keymap::locks(mods_locked, caps, num);
                if std::mem::replace(&mut state.seat_state.group, group) != group {
                    state.layout_changed();
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.seat_state.repeat_rate = rate;
                state.seat_state.repeat_delay = delay;
                state.layout_changed();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlTouch, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down {
                serial,
                surface,
                id,
                x,
                y,
                time,
                ..
            } => {
                state.serial = serial;
                if surface.data::<MenuSurface>().is_some() {
                    state.menu_touch(serial, (x, y));
                    return;
                }
                if state.widget_touch_down(&surface, id, (x, y), serial) {
                    return;
                }
                let Some(task_id) = task_of(&surface) else {
                    return;
                };
                let (left, top) = state.surface_offset(task_id, &surface);
                let (x, y) = (x + left, y + top);
                // Move or Size from the window menu starts with this touch, held.
                if state.start_armed(task_id, serial, (x, y)) {
                    return;
                }
                let Some(window) = state.windows.get(&task_id) else {
                    return;
                };
                let position = window.model.point_to_pixels((x, y));
                if let Some(hit) = state.frame_at(task_id, (x, y), false) {
                    state.frame_touched(task_id, serial, (x, y), hit);
                    return;
                }
                // A caption button of a full screen window's revealed title bar.
                if let Some(button) = state.full_screen_button_at(task_id, position) {
                    if let Some(window) = state.windows.get_mut(&task_id) {
                        window.caption.pressed = Some(button);
                    }
                    state.seat_state.band_touch = Some((id, task_id, button, position));
                    state.redraw(task_id);
                    return;
                }
                // A touch in the app takes away a title bar a touch brought out.
                if let Some(window) = state.windows.get_mut(&task_id) {
                    if window.model.press_in_app() {
                        state.redraw(task_id);
                    }
                }
                (state.seat_state.touches).insert(id, (task_id, position, surface));
                state.seat_state.pressed = Some((task_id, serial));
                state.task_touch(task_id, touch(id, ContactPhase::Down, position), time);
            }
            wl_touch::Event::Motion { id, x, y, time, .. } => {
                if state.widget_touch_motion(id, (x, y)) {
                    return;
                }
                let Some((task_id, _, surface)) = state.seat_state.touches.get(&id).cloned() else {
                    return;
                };
                let (left, top) = state.surface_offset(task_id, &surface);
                let Some(window) = state.windows.get(&task_id) else {
                    return;
                };
                let position = window.model.point_to_pixels((x + left, y + top));
                (state.seat_state.touches).insert(id, (task_id, position, surface));
                state.task_touch(task_id, touch(id, ContactPhase::Move, position), time);
            }
            wl_touch::Event::Up { id, time, .. } => {
                if state.widget_touch_up(id) {
                    return;
                }
                // A touch on a revealed caption button presses it when it lifts.
                if let Some((touch_id, task_id, button, position)) = state.seat_state.band_touch {
                    if touch_id == id {
                        state.seat_state.band_touch = None;
                        if let Some(window) = state.windows.get_mut(&task_id) {
                            window.caption.pressed = None;
                        }
                        state.redraw(task_id);
                        if state.full_screen_button_at(task_id, position) == Some(button) {
                            state.caption_button_clicked(task_id, button);
                        }
                        return;
                    }
                }
                if let Some((task_id, position, _)) = state.seat_state.touches.remove(&id) {
                    state.task_touch(task_id, touch(id, ContactPhase::Up, position), time);
                }
            }
            wl_touch::Event::Cancel => state.touches_cancelled(),
            _ => {}
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for State {
    fn event(
        state: &mut Self,
        text_input: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                text_input.enable();
                state.text_input_enabled = true;
                text_input.set_content_type(ContentHint::empty(), ContentPurpose::Normal);
                text_input.commit();
                if let Some(task_id) = task_of(&surface) {
                    state.place_input_method(task_id);
                    // The editor the guest described last, once the window has the keyboard.
                    state.describe_editor(task_id);
                }
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                text_input.disable();
                state.text_input_enabled = false;
                text_input.commit();
                if let Some(task_id) = task_of(&surface) {
                    let events = match state.windows.get_mut(&task_id) {
                        Some(window) => window.ime.leave(),
                        None => Vec::new(),
                    };
                    for event in events {
                        state.input(event);
                    }
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text, cursor_begin, ..
            } => {
                if let Some(window) = state
                    .seat_state
                    .keyboard_focus
                    .and_then(|task_id| state.windows.get_mut(&task_id))
                {
                    window.ime.preedit(text, cursor_begin);
                }
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                if let Some(window) = state
                    .seat_state
                    .keyboard_focus
                    .and_then(|task_id| state.windows.get_mut(&task_id))
                {
                    window.ime.commit(text);
                }
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                if let Some(window) = state
                    .seat_state
                    .keyboard_focus
                    .and_then(|task_id| state.windows.get_mut(&task_id))
                {
                    window.ime.delete_surrounding(before_length, after_length);
                }
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let task_id = state.seat_state.keyboard_focus;
                let events = match task_id.and_then(|task_id| state.windows.get_mut(&task_id)) {
                    Some(window) => window.ime.done(),
                    None => Vec::new(),
                };
                // While a control's name is typed in the key map editor, it is the name's.
                if let Some(task_id) = task_id.filter(|task_id| state.key_map_naming(*task_id)) {
                    for event in events {
                        state.key_map_name_ime(task_id, &event);
                    }
                    return;
                }
                for event in events {
                    state.input(event);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletSeatV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpTabletSeatV2,
        _: zwp_tablet_seat_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, PenTool::default()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ()),
    ]);
}

impl Dispatch<ZwpTabletPadV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpTabletPadV2,
        _: zwp_tablet_pad_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, ZwpTabletPadV2, [
        zwp_tablet_pad_v2::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, ()),
    ]);
}

impl Dispatch<ZwpTabletPadGroupV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpTabletPadGroupV2,
        _: zwp_tablet_pad_group_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, ZwpTabletPadGroupV2, [
        zwp_tablet_pad_group_v2::EVT_RING_OPCODE => (ZwpTabletPadRingV2, ()),
        zwp_tablet_pad_group_v2::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, ()),
    ]);
}

wayland_client::delegate_noop!(State: ignore ZwpTabletV2);
wayland_client::delegate_noop!(State: ignore ZwpTabletPadRingV2);
wayland_client::delegate_noop!(State: ignore ZwpTabletPadStripV2);

impl Dispatch<ZwpTabletToolV2, PenTool> for State {
    fn event(
        state: &mut Self,
        tool: &ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        kind: &PenTool,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let pen = &mut state.seat_state.pen;
        match event {
            zwp_tablet_tool_v2::Event::Type {
                tool_type: WEnum::Value(tool_type),
            } => kind.is_eraser(tool_type == zwp_tablet_tool_v2::Type::Eraser),
            zwp_tablet_tool_v2::Event::ProximityIn {
                serial, surface, ..
            } => {
                pen.task = task_of(&surface);
                pen.widget = surface.data::<WidgetSurface>().map(|widget| widget.0);
                pen.surface = Some(surface);
                pen.in_frame = false;
                pen.tool.comes_with(kind);
                state.pen_came(tool, serial, qh);
            }
            zwp_tablet_tool_v2::Event::Removed => state.pen_removed(tool),
            zwp_tablet_tool_v2::Event::ProximityOut => pen.tool.left = true,
            zwp_tablet_tool_v2::Event::Down { serial } => {
                pen.tool.down = true;
                state.serial = serial;
            }
            zwp_tablet_tool_v2::Event::Up => pen.tool.down = false,
            zwp_tablet_tool_v2::Event::Motion { x, y } => pen.tool.position = (x, y),
            zwp_tablet_tool_v2::Event::Pressure { pressure } => pen.tool.pressed_with(pressure),
            zwp_tablet_tool_v2::Event::Tilt { tilt_x, tilt_y } => {
                pen.tool.tilt = (tilt_x as f32, tilt_y as f32)
            }
            zwp_tablet_tool_v2::Event::Button {
                button,
                state: WEnum::Value(button_state),
                ..
            } => (pen.tool).button(
                button,
                button_state == zwp_tablet_tool_v2::ButtonState::Pressed,
            ),
            zwp_tablet_tool_v2::Event::Frame { .. } => state.pen_frame(),
            _ => {}
        }
    }
}

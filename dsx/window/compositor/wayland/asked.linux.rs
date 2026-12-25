//! What an app asks of its window ([`WindowCall`]), and what a guest that follows its windows is
//! told of them ([`WindowPlace`]).

use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
    xdg_toplevel_icon_v1::XdgToplevelIconV1,
};

use super::shm::ShmBuffer;
use super::State;
use crate::compositor::toplevel::{Reported, States, Toplevel};
use crate::compositor::window_hosts::FromHost;
use crate::input::seat_pointer::Edge;
use crate::window_words::{WindowCall, WindowEdges, WindowPlace};

/// The side of the picture a window gives the desktop, where that has said none.
pub(crate) const ICON_SIDE: u32 = 64;

/// The edges as the desktop numbers them; `None` for ones no drag moves together.
fn resize_edge(edges: WindowEdges) -> Option<ResizeEdge> {
    let number = [
        (edges.top, Edge::Top),
        (edges.bottom, Edge::Bottom),
        (edges.left, Edge::Left),
        (edges.right, Edge::Right),
    ]
    .into_iter()
    .filter(|(moved, _)| *moved)
    .fold(0, |sum, (_, edge)| sum | edge as u32);
    ResizeEdge::try_from(number)
        .ok()
        .filter(|edge| *edge != ResizeEdge::None)
}

/// How the window is shown after a `configure` that had `reported` reported. A client is not told
/// where on the desktop its window is, so that stays at 0.
fn place_of(model: &Toplevel, reported: &[Reported]) -> WindowPlace {
    let States {
        maximized,
        fullscreen,
        tiled,
        resizing,
        ..
    } = model.states;
    let (width, height) = (reported.iter())
        .find_map(|report| match report {
            Reported::Resized { width, height } => Some((*width, *height)),
            _ => None,
        })
        .unwrap_or(model.shown);
    WindowPlace {
        left: 0,
        top: 0,
        width,
        height,
        maximized,
        snapped: tiled && !maximized && !fullscreen,
        full_screen: fullscreen,
        resizing,
    }
}

impl State {
    /// The app of `task_id` asks this of its window: the desktop does it as if the user had
    /// used the window's own title bar.
    pub(crate) fn window_call(&mut self, task_id: i32, call: WindowCall) {
        // The desktop moves and sizes a window only from the press that is down.
        let press = if self.seat_state.pointer_in_app {
            self.data_state.press_serial
        } else {
            self.serial
        };
        let Some(window) = self.windows.get(&task_id) else {
            return;
        };
        let toplevel = &window.toplevel;
        match call {
            WindowCall::Move => {
                if let Some(seat) = &self.seat {
                    toplevel._move(seat, press);
                }
            }
            WindowCall::Resize(edges) => {
                if let (Some(seat), Some(edge)) = (&self.seat, resize_edge(edges)) {
                    toplevel.resize(seat, press, edge);
                }
            }
            WindowCall::Maximize(true) => toplevel.set_maximized(),
            WindowCall::Maximize(false) => toplevel.unset_maximized(),
            WindowCall::Minimize => toplevel.set_minimized(),
            WindowCall::Menu { x, y } => {
                let at = window.model.place_to_logical((x, y));
                self.desktop_window_menu_at(task_id, press, at);
            }
            WindowCall::Activate => {
                let Some(activation) = &self.activation else {
                    return;
                };
                // The desktop decides by what the user did last whether the window may come.
                let token = activation.get_activation_token(&self.qh, task_id);
                if let Some(seat) = &self.seat {
                    token.set_serial(self.serial, seat);
                }
                let from = (self.seat_state.keyboard_focus).and_then(|id| self.windows.get(&id));
                if let Some(from) = from {
                    token.set_surface(&from.surface);
                }
                token.commit();
            }
        }
    }

    /// Tells a guest that follows its windows how the window of `task_id` is shown, when that is
    /// news.
    pub(crate) fn tell_place(&mut self, task_id: i32, reported: &[Reported]) {
        if !super::desktop_names().guest_model.follows_windows {
            return;
        }
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let place = place_of(&window.model, reported);
        if place.is_news(window.place_told.as_ref()) {
            window.place_told = Some(place);
            self.report(FromHost::Placed { task_id, place });
        }
    }

    /// Gives the desktop the picture of the window's app, for its taskbar and window list, where
    /// it takes one.
    pub(crate) fn show_icon(&mut self, task_id: i32) {
        let Some(manager) = &self.icons else {
            return;
        };
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        let side = self.icon_side.unwrap_or(ICON_SIDE);
        let Some(pixels) = window.icon.at(side) else {
            return;
        };
        let format = wayland_client::protocol::wl_shm::Format::Argb8888;
        let Ok(mut picture) = ShmBuffer::with_format(&self.shm, &self.qh, (side, side), format)
        else {
            return;
        };
        picture.write(pixels);
        let icon = manager.create_icon(&self.qh, ());
        icon.add_buffer(&picture.buffer, 1);
        manager.set_icon(&window.toplevel, Some(&icon));
        // Before its picture, which goes at the end of this.
        icon.destroy();
    }
}

impl Dispatch<XdgActivationTokenV1, i32> for State {
    fn event(
        state: &mut Self,
        token: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        task_id: &i32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let xdg_activation_token_v1::Event::Done { token: name } = event else {
            return;
        };
        token.destroy();
        if let (Some(activation), Some(window)) = (&state.activation, state.windows.get(task_id)) {
            activation.activate(name, &window.surface);
        }
    }
}

impl Dispatch<XdgToplevelIconManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &XdgToplevelIconManagerV1,
        event: xdg_toplevel_icon_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel_icon_manager_v1::Event::IconSize { size } = event {
            // The largest it wants, which it makes the others of.
            let side = size.clamp(1, 256) as u32;
            state.icon_side = Some(state.icon_side.map_or(side, |known| known.max(side)));
        }
    }
}

delegate_noop!(State: ignore XdgActivationV1);
delegate_noop!(State: ignore XdgToplevelIconV1);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::display_model::TRACED;

    #[test]
    fn l_fr4_an_app_sizes_its_window_by_the_edges_a_window_has() {
        let edges = |left, top, right, bottom| {
            resize_edge(WindowEdges {
                left,
                top,
                right,
                bottom,
            })
        };
        assert_eq!(edges(false, true, false, false), Some(ResizeEdge::Top));
        assert_eq!(
            edges(true, false, false, true),
            Some(ResizeEdge::BottomLeft)
        );
        assert_eq!(
            edges(false, false, true, true),
            Some(ResizeEdge::BottomRight)
        );
        assert_eq!(edges(false, false, false, false), None);
        assert_eq!(edges(true, false, true, false), None);
    }

    #[test]
    fn l_fr4_a_window_the_desktop_maximised_is_told_with_its_size() {
        let mut model = Toplevel::new(&TRACED, 7, "org.example.App", "App", (800, 600));
        let first = place_of(&model, &[]);
        assert_eq!((first.width, first.height), (800, 600));
        assert!(first.is_news(None));
        let states = States {
            maximized: true,
            tiled: true,
            ..States::default()
        };
        let reported = model.configure((1920, 1040), states);
        let now = place_of(&model, &reported);
        assert_eq!((now.width, now.height), (1920, 1040));
        assert!(now.maximized && !now.snapped && !now.full_screen);
        assert!(now.is_news(Some(&first)));
        assert!(!now.is_news(Some(&now)));
    }
}

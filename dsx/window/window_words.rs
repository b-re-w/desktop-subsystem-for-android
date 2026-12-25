//! What some guests say of their windows, and hear of them, beyond a task's own words.
//!
//! An app of a desktop guest knows windows as its own system has them: it follows where its
//! window is and whether it is maximised. A guest says in its [`GuestModel`] what of this it
//! follows. A guest that shows each app as a task, and tells it nothing but its size, has none
//! of it, and its windows send and receive nothing for it.
//!
//! [`GuestModel`]: crate::guest_model::GuestModel

use crate::tasks::Bounds;
use dsx_protocol::window_host::types::{self, envelope::Body};

/// Where a window is on the host's desktop and how it is shown, for a guest that follows it
/// ([`GuestModel::follows_windows`](crate::guest_model::GuestModel::follows_windows)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct WindowPlace {
    /// The client area's top left corner on the host's desktop, in its pixels. While the user
    /// moves the window it is where the window was before; the end of the move says the new one.
    pub left: i32,
    pub top: i32,
    /// The client area's size, in pixels.
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    /// The desktop gave the window a part of its monitor.
    pub snapped: bool,
    pub full_screen: bool,
    /// The user drags an edge of the window now.
    pub resizing: bool,
}

impl WindowPlace {
    /// Whether the guest is to be told of this place when it was last told `told`. A new size
    /// alone is not told here: it is asked of the task, at the pace its app draws.
    pub fn is_news(&self, told: Option<&WindowPlace>) -> bool {
        told.is_none_or(|told| {
            WindowPlace {
                width: told.width,
                height: told.height,
                ..*self
            } != *told
        })
    }
}

/// What such a guest says of one of its windows, passed to the window's host as it comes
/// ([`ManagerEvent::Word`](crate::compositor::window_manager::ManagerEvent::Word)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowWord {
    /// The app asks this of its window now. It is asked once: a window that is not open has
    /// nothing to do for it, and one that opens later is not asked again.
    Call(WindowCall),
    /// The app draws the whole of its window, title bar and buttons, or (`None`) leaves its
    /// title bar to the host.
    OwnFrame(Option<OwnFrame>),
}

/// The frame an app draws around its own window: the host draws no title bar over it, and keeps
/// the edges the user sizes the window by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnFrame {
    /// Where the app has its maximise button, in the client area's pixels: the desktop offers
    /// what it offers over a window's maximise button there. `None` when the app has none or
    /// did not say.
    pub maximize: Option<Bounds>,
}

/// What a guest last said of a window that stays so until it says otherwise, told again to a
/// window that opens later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TaskWords {
    own_frame: Option<OwnFrame>,
}

impl TaskWords {
    /// Notes `word`. Whether an open window is to be told: it is news, or asked once.
    pub fn take(&mut self, word: &WindowWord) -> bool {
        match word {
            WindowWord::Call(_) => true,
            WindowWord::OwnFrame(own) => std::mem::replace(&mut self.own_frame, *own) != *own,
        }
    }

    /// What a window that opens has to be told: whatever differs from a window of which
    /// nothing was said.
    pub fn told(&self) -> Vec<WindowWord> {
        let mut told = Vec::new();
        if self.own_frame.is_some() {
            told.push(WindowWord::OwnFrame(self.own_frame));
        }
        told
    }
}

/// What an app asks of its window, as its own title bar, menu or edges let the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCall {
    /// The user drags the window from where the pointer or the finger is down.
    Move,
    /// The user drags these edges of the window with the button that is down.
    Resize(WindowEdges),
    /// Maximised, or back to its own size.
    Maximize(bool),
    Minimize,
    /// The window's menu, at this point of the client area.
    Menu {
        x: i32,
        y: i32,
    },
    /// The window comes to the front and takes the keyboard.
    Activate,
}

/// The edges of a window a drag moves: one of them, or two that meet in a corner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowEdges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

/// `word` about `task_id`'s window as the window host's channel carries it.
pub(crate) fn to_wire(task_id: i32, word: WindowWord) -> Body {
    match word {
        WindowWord::Call(call) => {
            let mut wire = types::CallWindow {
                task_id,
                ..Default::default()
            };
            let kind = match call {
                WindowCall::Move => types::WindowCall::Move,
                WindowCall::Resize(edges) => {
                    wire.left = edges.left;
                    wire.top = edges.top;
                    wire.right = edges.right;
                    wire.bottom = edges.bottom;
                    types::WindowCall::Resize
                }
                WindowCall::Maximize(true) => types::WindowCall::Maximize,
                WindowCall::Maximize(false) => types::WindowCall::Restore,
                WindowCall::Minimize => types::WindowCall::Minimize,
                WindowCall::Menu { x, y } => {
                    (wire.x, wire.y) = (x, y);
                    types::WindowCall::Menu
                }
                WindowCall::Activate => types::WindowCall::Activate,
            };
            wire.call = kind as i32;
            Body::CallWindow(wire)
        }
        WindowWord::OwnFrame(own) => {
            let at = own.and_then(|own| own.maximize);
            let button = at.unwrap_or_default();
            Body::SetOwnFrame(types::SetOwnFrame {
                task_id,
                own: own.is_some(),
                has_maximize: at.is_some(),
                left: button.left,
                top: button.top,
                right: button.right,
                bottom: button.bottom,
            })
        }
    }
}

/// The frame the channel said the app draws.
pub(crate) fn own_frame_from_wire(wire: &types::SetOwnFrame) -> WindowWord {
    WindowWord::OwnFrame(wire.own.then(|| OwnFrame {
        maximize: wire.has_maximize.then_some(Bounds {
            left: wire.left,
            top: wire.top,
            right: wire.right,
            bottom: wire.bottom,
        }),
    }))
}

/// The call the channel carried; `None` for one this side does not know.
pub(crate) fn call_from_wire(wire: &types::CallWindow) -> Option<WindowWord> {
    let call = match types::WindowCall::try_from(wire.call).ok()? {
        types::WindowCall::Unspecified => return None,
        types::WindowCall::Move => WindowCall::Move,
        types::WindowCall::Resize => WindowCall::Resize(WindowEdges {
            left: wire.left,
            top: wire.top,
            right: wire.right,
            bottom: wire.bottom,
        }),
        types::WindowCall::Maximize => WindowCall::Maximize(true),
        types::WindowCall::Restore => WindowCall::Maximize(false),
        types::WindowCall::Minimize => WindowCall::Minimize,
        types::WindowCall::Menu => WindowCall::Menu {
            x: wire.x,
            y: wire.y,
        },
        types::WindowCall::Activate => WindowCall::Activate,
    };
    Some(WindowWord::Call(call))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_fr4_what_an_app_asks_of_its_window_reaches_the_window_as_it_was_asked() {
        for call in [
            WindowCall::Move,
            WindowCall::Resize(WindowEdges {
                left: true,
                bottom: true,
                ..WindowEdges::default()
            }),
            WindowCall::Maximize(true),
            WindowCall::Maximize(false),
            WindowCall::Minimize,
            WindowCall::Menu { x: -3, y: 40 },
            WindowCall::Activate,
        ] {
            let Body::CallWindow(wire) = to_wire(7, WindowWord::Call(call)) else {
                panic!("a call goes as a call");
            };
            assert_eq!(wire.task_id, 7);
            assert_eq!(call_from_wire(&wire), Some(WindowWord::Call(call)));
        }
        assert_eq!(call_from_wire(&types::CallWindow::default()), None);
    }

    #[test]
    fn l_fr4_the_frame_an_app_draws_is_kept_for_its_next_window() {
        let button = Bounds {
            left: 700,
            top: 0,
            right: 746,
            bottom: 32,
        };
        let frames = [
            None,
            Some(OwnFrame { maximize: None }),
            Some(OwnFrame {
                maximize: Some(button),
            }),
        ];
        for own in frames {
            let Body::SetOwnFrame(wire) = to_wire(3, WindowWord::OwnFrame(own)) else {
                panic!("a frame goes as a frame");
            };
            assert_eq!(own_frame_from_wire(&wire), WindowWord::OwnFrame(own));
        }
        let mut words = TaskWords::default();
        // Nothing is said of a window whose guest says nothing.
        assert!(words.told().is_empty());
        assert!(!words.take(&WindowWord::OwnFrame(None)));
        let own = WindowWord::OwnFrame(frames[2]);
        assert!(words.take(&own));
        assert!(!words.take(&own));
        assert_eq!(words.told(), vec![own]);
        // A call is asked each time, and never of a window that opens later.
        assert!(words.take(&WindowWord::Call(WindowCall::Move)));
        assert_eq!(words.told().len(), 1);
    }

    #[test]
    fn l_fr4_a_place_is_told_once_and_a_size_alone_is_not() {
        let place = WindowPlace {
            left: 10,
            top: 20,
            width: 300,
            height: 200,
            ..WindowPlace::default()
        };
        assert!(place.is_news(None));
        assert!(!place.is_news(Some(&place)));
        let sized = WindowPlace {
            width: 301,
            ..place
        };
        assert!(!sized.is_news(Some(&place)));
        let maximized = WindowPlace {
            maximized: true,
            ..sized
        };
        assert!(maximized.is_news(Some(&place)));
        assert!(WindowPlace { left: 11, ..place }.is_news(Some(&place)));
    }
}

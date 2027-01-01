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
use std::collections::BTreeSet;
use std::sync::Arc;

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
    /// How the pointer looks over the window. The arrow until the app says otherwise.
    Pointer(PointerLook),
    /// The window, an overlay, is a popup of this window: a menu, a list or a tip. Its place is
    /// then from the top left corner of that window's client area, in the pixels its app draws
    /// at, and it goes with that window. It takes no focus and blocks nothing. Said before the
    /// overlay itself is, and for good.
    PopupOf(i32),
    /// The window, a task's, is a dialog of this other task's window, or (`None`) of none. It
    /// stays above that window and is out of the desktop's list of windows, as the desktop has
    /// a dialog of its own. Both take input: an app that wants its window blocked blocks it.
    OwnedBy(Option<i32>),
}

/// The window that owns the dialog `task_id`, of the windows that are open. `said` gives the one
/// an app said a window is a dialog of, when that one is open. Windows that own each other in a
/// ring own nothing: no desktop can put each of them above the next.
pub fn owner_of(task_id: i32, said: impl Fn(i32) -> Option<i32>) -> Option<i32> {
    let owner = said(task_id)?;
    let mut seen = BTreeSet::new();
    let mut at = owner;
    while at != task_id {
        match said(at) {
            Some(next) if seen.insert(at) => at = next,
            // The top of them, or a ring this window is not in.
            _ => return Some(owner),
        }
    }
    None
}

/// How an app has the pointer look over its window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerLook {
    /// The desktop's own pointer of this meaning, at the size and in the colours the user chose.
    Shape(PointerShape),
    /// None is shown over the window.
    Hidden,
    /// A picture of the app's.
    Image(Arc<PointerImage>),
}

impl Default for PointerLook {
    fn default() -> Self {
        PointerLook::Shape(PointerShape::Default)
    }
}

/// The picture an app draws the pointer as.
#[derive(Clone, PartialEq, Eq)]
pub struct PointerImage {
    pub width: u32,
    pub height: u32,
    /// The pixel that points.
    pub hot: (u32, u32),
    /// Premultiplied RGBA, row by row from the top.
    rgba: Vec<u8>,
}

impl PointerImage {
    /// The most pixels a side has: a pointer larger than this is a mistake or worse.
    pub const MAX_SIDE: u32 = 1024;

    /// The picture, or `None` for one whose size makes no sense or is not that of its pixels.
    /// A point outside it is taken to its nearest pixel.
    pub fn new(width: u32, height: u32, hot: (i32, i32), rgba: Vec<u8>) -> Option<PointerImage> {
        let sides = 1..=Self::MAX_SIDE;
        let fits = sides.contains(&width) && sides.contains(&height);
        (fits && rgba.len() == (width * height * 4) as usize).then(|| PointerImage {
            width,
            height,
            hot: (
                hot.0.clamp(0, width as i32 - 1) as u32,
                hot.1.clamp(0, height as i32 - 1) as u32,
            ),
            rgba,
        })
    }

    /// Its pixels as blue, green, red and alpha, the colours multiplied by the alpha.
    pub fn premultiplied_bgra(&self) -> Vec<u8> {
        let mut pixels = self.rgba.clone();
        pixels
            .chunks_exact_mut(4)
            .for_each(|pixel| pixel.swap(0, 2));
        pixels
    }

    /// Its pixels as blue, green, red and alpha, the colours not multiplied by the alpha.
    pub fn straight_bgra(&self) -> Vec<u8> {
        let straight = |value: u8, alpha: u8| match alpha {
            0 => 0,
            alpha => ((u32::from(value) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255),
        };
        self.rgba
            .chunks_exact(4)
            .flat_map(|p| {
                let to = |at: usize| straight(p[at], p[3]) as u8;
                [to(2), to(1), to(0), p[3]]
            })
            .collect()
    }
}

impl std::fmt::Debug for PointerImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (width, height) = (self.width, self.height);
        write!(f, "PointerImage({width}x{height}, {:?})", self.hot)
    }
}

/// The meanings a desktop has pointers for, numbered as the desktops of Linux number them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum PointerShape {
    #[default]
    Default = 1,
    ContextMenu = 2,
    Help = 3,
    Pointer = 4,
    Progress = 5,
    Wait = 6,
    Cell = 7,
    Crosshair = 8,
    Text = 9,
    VerticalText = 10,
    Alias = 11,
    Copy = 12,
    Move = 13,
    NoDrop = 14,
    NotAllowed = 15,
    Grab = 16,
    Grabbing = 17,
    EResize = 18,
    NResize = 19,
    NeResize = 20,
    NwResize = 21,
    SResize = 22,
    SeResize = 23,
    SwResize = 24,
    WResize = 25,
    EwResize = 26,
    NsResize = 27,
    NeswResize = 28,
    NwseResize = 29,
    ColResize = 30,
    RowResize = 31,
    AllScroll = 32,
    ZoomIn = 33,
    ZoomOut = 34,
}

impl PointerShape {
    /// Every shape, in the order of its number, from 1.
    pub const ALL: [PointerShape; 34] = [
        PointerShape::Default,
        PointerShape::ContextMenu,
        PointerShape::Help,
        PointerShape::Pointer,
        PointerShape::Progress,
        PointerShape::Wait,
        PointerShape::Cell,
        PointerShape::Crosshair,
        PointerShape::Text,
        PointerShape::VerticalText,
        PointerShape::Alias,
        PointerShape::Copy,
        PointerShape::Move,
        PointerShape::NoDrop,
        PointerShape::NotAllowed,
        PointerShape::Grab,
        PointerShape::Grabbing,
        PointerShape::EResize,
        PointerShape::NResize,
        PointerShape::NeResize,
        PointerShape::NwResize,
        PointerShape::SResize,
        PointerShape::SeResize,
        PointerShape::SwResize,
        PointerShape::WResize,
        PointerShape::EwResize,
        PointerShape::NsResize,
        PointerShape::NeswResize,
        PointerShape::NwseResize,
        PointerShape::ColResize,
        PointerShape::RowResize,
        PointerShape::AllScroll,
        PointerShape::ZoomIn,
        PointerShape::ZoomOut,
    ];

    /// The shape with this number; `None` for a number that names none.
    pub fn from_number(number: u32) -> Option<PointerShape> {
        let at = number.checked_sub(1)?;
        Self::ALL.get(at as usize).copied()
    }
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
    pointer: PointerLook,
    popup_of: Option<i32>,
    owned_by: Option<i32>,
}

impl TaskWords {
    /// Notes `word`. Whether an open window is to be told: it is news, or asked once.
    pub fn take(&mut self, word: &WindowWord) -> bool {
        match word {
            WindowWord::Call(_) => true,
            WindowWord::OwnFrame(own) => std::mem::replace(&mut self.own_frame, *own) != *own,
            WindowWord::Pointer(look) => {
                std::mem::replace(&mut self.pointer, look.clone()) != *look
            }
            WindowWord::PopupOf(owner) => self.popup_of.replace(*owner) != Some(*owner),
            WindowWord::OwnedBy(owner) => std::mem::replace(&mut self.owned_by, *owner) != *owner,
        }
    }

    /// What a window that opens has to be told: whatever differs from a window of which
    /// nothing was said.
    pub fn told(&self) -> Vec<WindowWord> {
        let mut told: Vec<_> = self.popup_of.map(WindowWord::PopupOf).into_iter().collect();
        if self.owned_by.is_some() {
            told.push(WindowWord::OwnedBy(self.owned_by));
        }
        if self.own_frame.is_some() {
            told.push(WindowWord::OwnFrame(self.own_frame));
        }
        if self.pointer != PointerLook::default() {
            told.push(WindowWord::Pointer(self.pointer.clone()));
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
                window_id: task_id,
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
                window_id: task_id,
                own: own.is_some(),
                has_maximize: at.is_some(),
                left: button.left,
                top: button.top,
                right: button.right,
                bottom: button.bottom,
            })
        }
        WindowWord::Pointer(look) => {
            let mut wire = types::SetPointerLook {
                window_id: task_id,
                ..Default::default()
            };
            match look {
                PointerLook::Shape(shape) => wire.shape = shape as u32,
                PointerLook::Hidden => wire.hidden = true,
                PointerLook::Image(image) => {
                    (wire.width, wire.height) = (image.width, image.height);
                    (wire.hot_x, wire.hot_y) = image.hot;
                    wire.rgba = image.rgba.clone();
                }
            }
            Body::SetPointerLook(wire)
        }
        WindowWord::PopupOf(owner_id) => Body::SetPopup(types::SetPopup { window_id: task_id, owner_id }),
        WindowWord::OwnedBy(owner) => Body::SetOwner(types::SetOwner {
            window_id: task_id,
            owner_id: owner.unwrap_or(0),
        }),
    }
}

/// The owner the channel said a window has.
pub(crate) fn owner_from_wire(wire: &types::SetOwner) -> WindowWord {
    WindowWord::OwnedBy((wire.owner_id != 0).then_some(wire.owner_id))
}

/// The pointer's look the channel carried; `None` for one that makes no sense.
pub(crate) fn pointer_from_wire(wire: types::SetPointerLook) -> Option<WindowWord> {
    let look = if wire.hidden {
        PointerLook::Hidden
    } else if wire.shape != 0 {
        PointerLook::Shape(PointerShape::from_number(wire.shape)?)
    } else {
        let hot = (
            i32::try_from(wire.hot_x).ok()?,
            i32::try_from(wire.hot_y).ok()?,
        );
        let image = PointerImage::new(wire.width, wire.height, hot, wire.rgba)?;
        PointerLook::Image(Arc::new(image))
    };
    Some(WindowWord::Pointer(look))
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
            assert_eq!(wire.window_id, 7);
            assert_eq!(call_from_wire(&wire), Some(WindowWord::Call(call)));
        }
        assert_eq!(call_from_wire(&types::CallWindow::default()), None);
    }

    #[test]
    fn l_fr4_a_popup_is_told_its_owner_before_anything_else() {
        let popup = WindowWord::PopupOf(12);
        assert_eq!(
            to_wire(0x4000_0001, popup.clone()),
            Body::SetPopup(types::SetPopup {
                window_id: 0x4000_0001,
                owner_id: 12,
            })
        );
        let mut words = TaskWords::default();
        let look = WindowWord::Pointer(PointerLook::Hidden);
        assert!(words.take(&look));
        assert!(words.take(&popup));
        assert!(!words.take(&popup));
        assert_eq!(words.told(), vec![popup, look]);
    }

    #[test]
    fn l_fr4_a_dialogs_owner_reaches_its_window_and_the_one_that_opens_after_it() {
        let mut words = TaskWords::default();
        assert!(!words.take(&WindowWord::OwnedBy(None)), "no window has one");
        for owner in [Some(12), None] {
            let word = WindowWord::OwnedBy(owner);
            let Body::SetOwner(wire) = to_wire(3, word.clone()) else {
                panic!("an owner goes as an owner");
            };
            assert_eq!(wire.window_id, 3);
            assert_eq!(owner_from_wire(&wire), word);
            assert!(words.take(&word));
            assert!(!words.take(&word));
            let told: Vec<_> = owner.map(|_| word).into_iter().collect();
            assert_eq!(words.told(), told);
        }
    }

    #[test]
    fn l_fr4_windows_that_say_they_own_each_other_own_nothing() {
        let said = |said: &'static [(i32, i32)]| {
            move |task: i32| said.iter().find(|(id, _)| *id == task).map(|(_, to)| *to)
        };
        let chain = said(&[(3, 2), (2, 1)]);
        assert_eq!(owner_of(3, chain), Some(2));
        assert_eq!(owner_of(2, chain), Some(1));
        assert_eq!(owner_of(1, chain), None);
        // 1 is its own dialog, and 2 and 3 are each other's; 4 is a dialog of 3 all the same.
        let ring = said(&[(1, 1), (2, 3), (3, 2), (4, 3)]);
        for task in 1..=3 {
            assert_eq!(owner_of(task, ring), None);
        }
        assert_eq!(owner_of(4, ring), Some(3));
    }

    #[test]
    fn l_fr5_the_pointer_an_app_asks_for_reaches_its_window() {
        let image = PointerImage::new(2, 1, (5, -1), vec![64, 0, 32, 128, 9, 9, 9, 0]).unwrap();
        assert_eq!(image.hot, (1, 0), "the point stays in the picture");
        // Half see-through: its colours come back to what they were; clear pixels have none.
        assert_eq!(image.straight_bgra(), vec![64, 0, 128, 128, 0, 0, 0, 0]);
        let looks = [
            PointerLook::Hidden,
            PointerLook::Shape(PointerShape::Text),
            PointerLook::Image(Arc::new(image)),
        ];
        let mut words = TaskWords::default();
        for look in looks {
            let word = WindowWord::Pointer(look);
            let Body::SetPointerLook(wire) = to_wire(3, word.clone()) else {
                panic!("a look goes as a look");
            };
            assert_eq!(pointer_from_wire(wire), Some(word.clone()));
            assert!(words.take(&word));
            assert!(!words.take(&word));
            assert_eq!(words.told(), vec![word]);
        }
        assert!(words.take(&WindowWord::Pointer(PointerLook::default())));
        assert!(words.told().is_empty(), "a window opens with the arrow");
    }

    #[test]
    fn l_fr5_a_pointers_picture_is_no_larger_than_it_says() {
        assert!(PointerImage::new(2, 2, (0, 0), vec![0; 15]).is_none());
        assert!(PointerImage::new(0, 2, (0, 0), Vec::new()).is_none());
        assert!(PointerImage::new(u32::MAX, 2, (0, 0), vec![0; 8]).is_none());
        for (at, shape) in PointerShape::ALL.into_iter().enumerate() {
            assert_eq!(shape as usize, at + 1);
            assert_eq!(PointerShape::from_number(shape as u32), Some(shape));
        }
        assert_eq!(PointerShape::from_number(0), None);
        assert_eq!(PointerShape::from_number(35), None);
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

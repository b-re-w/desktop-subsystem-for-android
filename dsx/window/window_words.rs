//! What some guests say of their windows, and hear of them, beyond a task's own words.
//!
//! An app of a desktop guest knows windows as its own system has them: it follows where its
//! window is and whether it is maximised. A guest says in its [`GuestModel`] what of this it
//! follows. A guest that shows each app as a task, and tells it nothing but its size, has none
//! of it, and its windows send and receive nothing for it.
//!
//! [`GuestModel`]: crate::guest_model::GuestModel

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

#[cfg(test)]
mod tests {
    use super::*;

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

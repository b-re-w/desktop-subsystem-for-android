//! DSA's widget windows (the shared core's): Android's display numbers for their sizes
//! ([`geometry`]), the desk of a host that draws them itself with them ([`desk::Desk`]), and the
//! watch that ties them to DSA's service ([`service::sync`]).

pub use dsx_window::widget_windows::{card, gesture, keyboard, menu, paint, stack};

pub mod geometry;
pub mod service;

/// The desk of a host that draws its widget windows itself, of Android's widgets.
pub mod desk {
    pub use dsx_window::widget_windows::desk::*;

    /// DSA's widget windows, of Android's widgets.
    pub type Desk = GuestDesk<super::geometry::AndroidDisplay>;
}

pub use geometry::*;
pub use gesture::*;
pub use service::*;

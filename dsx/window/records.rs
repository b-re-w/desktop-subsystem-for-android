//! The small records the window layer keeps for an app (where its last window closed, where its
//! overlays lie), in a store the subsystem gives.
//!
//! The window layer decides what a record holds, what it is named and when it is read or
//! written. Where it is kept, and how, is the subsystem's: it hands the store to each call, so a
//! record is read and written at the moment the call asks, and nothing is kept in between.

use serde::de::DeserializeOwned;
use serde::Serialize;

/// Where the window layer's records are kept, each by its name.
pub trait RecordStore {
    /// The record `name`: `None` when none is kept, an error when one is kept but cannot be
    /// read.
    fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String>;

    /// Keeps `value` as the record `name`, in place of any kept before, so that a reader never
    /// sees half of it.
    fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String>;
}

/// What a window host remembers of its app between runs: the monitor the app's last window
/// closed on and at what size, and where the user left the app's overlay windows. The subsystem keeps them with
/// its own records of the app.
pub trait AppPlaces: Send + Sync {
    /// The monitor `package`'s last window closed on, if one was remembered and can be read.
    fn monitor(&self, package: &str) -> Option<String>;
    /// Remembers that `package`'s last window closed on the monitor `id`.
    fn remember_monitor(&self, package: &str, id: &str) -> Result<(), String>;
    /// The size `package`'s last window closed at, if it was remembered and can be read.
    fn closed_size(&self, package: &str) -> Option<crate::compositor::window_monitor::ClosedSize>;
    /// Remembers that `package`'s last window closed at `closed`.
    fn remember_closed_size(
        &self,
        package: &str,
        closed: crate::compositor::window_monitor::ClosedSize,
    ) -> Result<(), String>;
    /// Where `package`'s overlays were left, if that was remembered and can be read.
    fn overlay_plane(&self, package: &str) -> Option<crate::compositor::overlay_windows::Anchor>;
    /// Remembers `anchor` as where `package`'s overlays are.
    fn remember_overlay_plane(
        &self,
        package: &str,
        anchor: crate::compositor::overlay_windows::Anchor,
    ) -> Result<(), String>;
}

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

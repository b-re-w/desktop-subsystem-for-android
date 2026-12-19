//! The keyboard to touch map on an app's windows (the shared core's), for Android's apps: the
//! key map windows kept with DSA's key maps ([`crate::key_map::AndroidKeyMaps`]).

pub use dsx_window::key_map_windows::*;

/// The key maps of a host's task windows, with DSA's key maps. `W` is the host's window handle.
pub type KeyMapWindows<W> =
    dsx_window::key_map_windows::KeyMapWindows<W, crate::key_map::AndroidKeyMaps>;

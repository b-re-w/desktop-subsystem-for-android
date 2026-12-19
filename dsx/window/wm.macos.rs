//! The window manager on macOS: the window programs it starts and follows, and the frames it
//! hands them.
//!
//! - [`frame_slots`]: the pacing of one task's frames between renderer and window host.
//! - [`covers`]: which task windows their window hosts say are covered.
//! - [`program_end`]: how an app's window program ended, and whether it crashed.

#[path = "wm/covers.macos.rs"]
pub mod covers;
#[path = "wm/frame_slots.macos.rs"]
pub mod frame_slots;
#[path = "wm/program_end.macos.rs"]
pub mod program_end;

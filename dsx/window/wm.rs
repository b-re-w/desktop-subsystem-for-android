//! What a window manager keeps of the window programs it starts and the frames it hands them,
//! on a host where each app's windows are another program's (macOS).
//!
//! - [`frame_slots`]: the pacing of one task's frames between renderer and window host.
//! - [`covers`]: which task windows their window hosts say are covered.
//! - [`frame_sink`]: where a renderer's frames go.
//! - [`program_end`]: how an app's window program ended, and whether it crashed; the macOS
//!   kqueue that hears it is its `.macos.rs` adapter.

pub mod covers;
pub mod frame_sink;
pub mod frame_slots;
pub mod program_end;

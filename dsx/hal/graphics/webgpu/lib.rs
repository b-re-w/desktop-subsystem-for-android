//! The guest's Vulkan on the browser's WebGPU.

pub mod advertise;
pub mod commands;
pub mod compose;
pub mod device;
pub mod done;
pub mod executor;
pub mod formats;
pub mod gpu;
pub mod link;
pub mod objects;
pub mod pipeline;
pub mod present;
pub mod render_control;
pub mod render_pass;
pub mod serve;
pub mod shader;
pub mod stream;
pub mod transfer;
pub mod unpack;
pub mod vk;
pub mod wire;

// The window layer's own rules for a frame: when it is shown and what of it changed. That
// crate brings the desktops' code, which a browser has no use for, so only the rules come.
#[path = "../../../window/compositor/frame_buffers.rs"]
#[allow(dead_code)]
mod frame_buffers;
#[path = "../../../window/compositor/frame_damage.rs"]
#[allow(dead_code)]
mod frame_damage;
#[path = "../../../window/compositor/frame_gate.rs"]
#[allow(dead_code)]
mod frame_gate;

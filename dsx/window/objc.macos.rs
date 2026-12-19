//! The Objective-C helpers of the window code on macOS: the shared core's
//! ([`dsx_base::objc`]), and the frameworks the windows are drawn with: AppKit, Core Animation
//! and Metal.

pub use dsx_base::objc::*;

#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}
#[link(name = "Metal", kind = "framework")]
extern "C" {}

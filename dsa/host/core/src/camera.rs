//! The host's cameras for the user's Android: the shared device layer's camera port, under
//! DSA's names.

pub use dsx_hal::camera::*;

use std::sync::Arc;

use dsa_transport::{Listener, Stop};

/// [`dsx_hal::camera::serve`], with its lines naming the guest as Android.
pub fn serve(
    listener: Box<dyn Listener>,
    cameras: Arc<dyn Cameras>,
    build: String,
    stop: Stop,
    log: Arc<dyn Fn(&str) + Send + Sync>,
) {
    dsx_hal::camera::serve(listener, cameras, build, crate::IDENTITY.guest, stop, log)
}

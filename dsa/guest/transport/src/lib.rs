//! The guest side of the control channel.
//!
//! In the guest the control channel is a connection to the host: through a device the guest's
//! kernel has for it ([`host`]), or over vsock in a VM ([`vsock`]). The agent reaches this
//! through its native layer; the transport traits and the framing are the shared ones
//! from `dsa-transport`, so both ends agree on what a frame is.

#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod host;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod vsock;
/// The wait the vsock listener sleeps in, which the shared transport keeps.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use dsa_transport::listen_wake as wake;

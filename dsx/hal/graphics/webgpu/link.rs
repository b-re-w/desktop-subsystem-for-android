//! Where the guest's drawing leaves the guest.

use std::future::Future;

/// One of the guest's connections: bytes both ways, as the guest's driver writes and reads
/// them. Nothing before this point knows what draws, so another renderer (an app's own, beside
/// the page) is given the same bytes in place of the executor.
pub trait Link {
    /// The next bytes, or `None` once the guest has closed it.
    fn read(&mut self) -> impl Future<Output = Option<Vec<u8>>>;
    fn write(&mut self, bytes: Vec<u8>);
}

#[cfg(target_arch = "wasm32")]
#[path = "link.wasmJs.rs"]
pub mod page;

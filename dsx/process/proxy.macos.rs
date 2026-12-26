//! What finding a way takes on macOS: the socket's descriptor, and who answers a proxy that asks
//! who the user is, and which addresses the guest is kept from.

use crate::kernel::{send_all, HAND_SOCKET};
use dsx_kernel::guard::{Guard, Own, Peers};
use std::io::Result;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::Arc;

/// How a socket goes to the kernel's process: over the handing socket, behind the number that the
/// kernel's process gave the request. One message goes for each request, with no socket when there
/// is none, so that the kernel's process knows what may still come.
pub(crate) struct Hand(Option<u32>);

impl Hand {
    /// The kernel's process knows the socket by the number that this returns.
    pub(crate) fn over(mut self, stream: &TcpStream) -> Result<u64> {
        let Some(number) = self.0.take() else {
            return Ok(0);
        };
        send_all(HAND_SOCKET, &number.to_ne_bytes(), Some(stream.as_raw_fd()))?;
        Ok(number.into())
    }
}

/// The kernel's process ended the request and did not ask that `stream` be let go of: nobody wants it.
/// The kernel's process may have it still, or find it among what comes only later, so the connection
/// is ended for both.
pub(crate) fn let_go_unasked(stream: &TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

impl Drop for Hand {
    fn drop(&mut self) {
        if let Some(number) = self.0.take() {
            // A kernel's process that is gone waits for nothing.
            let _ = send_all(HAND_SOCKET, &number.to_ne_bytes(), None);
        }
    }
}

/// Finds the way for the request of number `number`, over the pipe that the kernel's process handed
/// over just before it asked.
pub fn answer_handed(number: usize) -> Result<()> {
    let pipe = crate::names::handed()?;
    super::answer(pipe, Hand(u32::try_from(number).ok()));
    Ok(())
}

/// Who answers a proxy that asks who the user is: nobody, so the program is told that it asked.
pub(crate) fn signer() -> Box<dyn dsx_proxy::sign::Signer> {
    Box::new(dsx_proxy::sign::Nobody)
}

/// Whether the guest is kept from `to`, one of the host's own services, as the kernel's process
/// keeps every other connection of the guest's. The host is asked for its addresses for this one
/// connection, so this process follows no news of them.
pub(crate) fn refuses(to: SocketAddr) -> bool {
    crate::contain::contained()
        && Guard::new(Arc::new(Own::new(dsx_kernel::networks::own_addresses)))
            .check(to, &Peers::default())
            .is_err()
}

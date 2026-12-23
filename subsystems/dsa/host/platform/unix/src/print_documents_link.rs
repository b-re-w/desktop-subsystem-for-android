//! The `print` link on a Unix host: the memory of each document an app in the guest prints, which
//! the agent hands over on a connection of its own to a socket of the user's.

use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

use dsa_host_core::print_link::PrintLinks;

use crate::user_link::UserLink;

/// Takes the agent's connections at `place`, for as long as the process runs, and files the memory
/// that comes on each in `links` until the print dialog takes it. `log` hears of a document whose
/// memory was not taken, which the agent then sends in pieces.
pub fn serve(
    place: &Path,
    links: Arc<PrintLinks>,
    log: Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<(), String> {
    let serve = move |mut stream: UnixStream| {
        let closer = stream
            .try_clone()
            .map_err(|e| format!("the connection has no closer: {e}"))?;
        links.serve(
            &mut stream,
            Box::new(move || {
                let _ = closer.shutdown(Shutdown::Both);
            }),
        )
    };
    UserLink::bind(place)?
        .serve("dsa-print-link", serve, move |why| {
            log(&format!("a print document's memory was not taken: {why}"))
        })
        .map_err(|e| format!("the agent's print documents have no thread: {e}"))
}

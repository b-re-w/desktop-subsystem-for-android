//! Ties adbd to the host's adb where the guest's kernel is a program of the host.
//!
//! The host cannot open a socket of the guest there, so adbd listens inside the guest alone and
//! this keeps one connection to the host open ahead of time while developer mode is on. A byte on
//! it says that a client of adb took it: it is then tied to adbd, and the next one is opened.
//! Nothing runs on a timer. A connection the host ended, or could not give, is opened again when
//! the host says developer mode is on again, which it does each time the control channel comes up.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard};

/// The abstract socket adbd listens on, which `dsa-adb.rc` names to it.
pub const ADBD_SOCKET: &[u8] = b"dsa-adb";

/// Opens a connection to the host, or says that this guest has no such way there (a VM, whose
/// adbd the host reaches itself).
pub type ToHost = Box<dyn Fn() -> io::Result<Option<UnixStream>> + Send + Sync>;
/// Opens a connection to adbd.
pub type ToAdbd = Box<dyn Fn() -> io::Result<UnixStream> + Send + Sync>;

/// Keeps a connection open for adb while developer mode is on.
#[derive(Clone)]
pub struct AdbLink(Arc<Inner>);

struct Inner {
    to_host: ToHost,
    to_adbd: ToAdbd,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    /// Counts the switches: what was begun for an older one ends.
    switch: u64,
    /// The connection no client took yet.
    open: Option<UnixStream>,
}

impl AdbLink {
    pub fn new(to_host: ToHost, to_adbd: ToAdbd) -> AdbLink {
        AdbLink(Arc::new(Inner {
            to_host,
            to_adbd,
            now: Mutex::default(),
        }))
    }

    /// Follows developer mode. Clients that are tied to adbd already stay until it stops.
    pub fn switch(&self, on: bool) {
        let (switch, open) = {
            let mut now = self.0.now();
            now.switch += 1;
            (now.switch, now.open.take())
        };
        if let Some(open) = open {
            let _ = open.shutdown(Shutdown::Both);
        }
        if on {
            let inner = Arc::clone(&self.0);
            spawn("dsa-adb-link", move || inner.keep_open(switch));
        }
    }
}

impl Inner {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn keep_open(self: Arc<Self>, switch: u64) {
        while let Some(client) = self.next_client(switch) {
            let inner = Arc::clone(&self);
            spawn("dsa-adb-client", move || match (inner.to_adbd)() {
                Ok(adbd) => tie(client, adbd),
                Err(why) => eprintln!("dsa-channeld: adbd cannot be reached for adb: {why}"),
            });
        }
    }

    /// A connection a client of adb took; `None` once there will be none.
    fn next_client(&self, switch: u64) -> Option<UnixStream> {
        let mut link = match (self.to_host)() {
            Ok(link) => link?,
            Err(why) => {
                eprintln!("dsa-channeld: the host takes no connection for adb: {why}");
                return None;
            }
        };
        let open = link.try_clone().ok()?;
        {
            let mut now = self.now();
            if now.switch != switch {
                return None;
            }
            now.open = Some(open);
        }
        let taken = link.read_exact(&mut [0]).is_ok();
        let mut now = self.now();
        if now.switch != switch {
            return None;
        }
        now.open = None;
        taken.then_some(link)
    }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    if let Err(why) = std::thread::Builder::new().name(name.into()).spawn(run) {
        eprintln!("dsa-channeld: adb is not served: {why}");
    }
}

/// Copies both ways until either ends, then ends both.
fn tie(client: UnixStream, adbd: UnixStream) {
    let (Ok(from_client), Ok(from_adbd)) = (client.try_clone(), adbd.try_clone()) else {
        return;
    };
    spawn("dsa-adb-copy", move || copy(from_adbd, client));
    copy(from_client, adbd);
}

fn copy(mut from: UnixStream, mut to: UnixStream) {
    // adb's own messages are up to 1 MiB; a socket holds less.
    let mut bytes = vec![0; 64 * 1024];
    loop {
        match from.read(&mut bytes) {
            Ok(0) => break,
            Ok(read) => {
                if to.write_all(&bytes[..read]).is_err() {
                    break;
                }
            }
            Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    const SOON: Duration = Duration::from_secs(10);

    /// The host's ends of the connections the guest opens, and adbd's ends of those tied to it.
    fn guest() -> (AdbLink, Receiver<UnixStream>, Receiver<UnixStream>) {
        let (host, at_host) = channel();
        let (adbd, at_adbd) = channel();
        let (host, adbd) = (Mutex::new(host), Mutex::new(adbd));
        let open = move |to: &Mutex<std::sync::mpsc::Sender<UnixStream>>| {
            let (ours, theirs) = UnixStream::pair()?;
            theirs.set_read_timeout(Some(SOON))?;
            let _ = to.lock().unwrap().send(theirs);
            Ok::<_, io::Error>(ours)
        };
        let link = AdbLink::new(
            Box::new(move || open(&host).map(Some)),
            Box::new(move || open(&adbd)),
        );
        (link, at_host, at_adbd)
    }

    #[test]
    fn fr20_each_client_of_adb_is_tied_to_adbd_and_the_next_connection_is_open() {
        let (link, at_host, at_adbd) = guest();
        link.switch(true);
        for round in 0..3u8 {
            let mut host = at_host.recv_timeout(SOON).unwrap();
            assert!(at_adbd.try_recv().is_err(), "adbd hears of a client only");
            host.write_all(&[1, b'c', round]).unwrap();
            let mut adbd = at_adbd.recv_timeout(SOON).unwrap();
            let mut came = [0; 2];
            adbd.read_exact(&mut came).unwrap();
            assert_eq!(came, [b'c', round]);
            adbd.write_all(b"ok").unwrap();
            host.read_exact(&mut came).unwrap();
            assert_eq!(&came, b"ok");
            drop(adbd);
            assert_eq!(host.read(&mut came).unwrap(), 0);
        }
    }

    #[test]
    fn fr20_developer_mode_turned_off_closes_the_open_connection() {
        let (link, at_host, at_adbd) = guest();
        link.switch(true);
        let mut host = at_host.recv_timeout(SOON).unwrap();
        link.switch(false);
        assert_eq!(host.read(&mut [0]).unwrap(), 0);
        assert!(at_host.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(at_adbd.try_recv().is_err());
    }

    #[test]
    fn fr20_a_connection_the_host_ended_is_opened_again_when_it_says_so() {
        let (link, at_host, _at_adbd) = guest();
        link.switch(true);
        drop(at_host.recv_timeout(SOON).unwrap());
        link.switch(true);
        let host = at_host.recv_timeout(SOON).unwrap();
        drop(host);
    }
}

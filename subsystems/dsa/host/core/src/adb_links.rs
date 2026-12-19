//! How developer mode's bridge ([`crate::adb_bridge`]) reaches the guest's adbd where only the
//! guest can open a connection.
//!
//! A guest whose kernel is a program of this host asks for the host's programs, and nothing on
//! the host can open a socket of the guest. So while developer mode is on, the guest keeps one
//! connection to the host open ahead of time. An adb client takes it: the host sends the one byte
//! [`TAKEN`], the guest ties the connection to its adbd and opens the next. Everything after that
//! byte is adb's own.

use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dsa_transport::accept_wait::{accept_until_stopped, Hold};
use dsa_transport::{Closer, Connection, FrameSender, Listener, Stop, TransportError};

use crate::adb_bridge::BridgeStream;

/// What the host sends when a client of adb takes the connection.
pub const TAKEN: u8 = 1;

/// The bootconfig line for a guest that opens the connections: its adbd listens inside the guest
/// only.
pub const BOOTCONFIG: &str = "androidboot.dsa.adb = \"device\"\n";

/// The connections the guest opened for adb and no client took yet.
pub struct AdbLinks {
    waiting: Arc<Waiting>,
    stop: Stop,
    accepting: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Waiting {
    /// The newest: the guest opens another only once it gave up on the one before or that one
    /// was taken.
    link: Mutex<Option<(Box<dyn Connection>, Hold)>>,
    came: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl AdbLinks {
    /// Takes the guest's connections from `listener`, whose connections carry bytes as they are.
    pub fn start(mut listener: Box<dyn Listener>) -> io::Result<AdbLinks> {
        let waiting = Arc::<Waiting>::default();
        let stop = Stop::new();
        let (kept, stopped) = (Arc::clone(&waiting), stop.clone());
        let accepting = thread::Builder::new()
            .name("dsa-adb-links".into())
            .spawn(move || {
                let ended = accept_until_stopped(
                    &mut *listener,
                    &stopped,
                    |error| {
                        if *error != TransportError::Closed {
                            eprintln!("adb: accepting Android's connections failed: {error}");
                        }
                    },
                    |link, hold| {
                        let older = lock(&kept.link).replace((link, hold));
                        kept.came.notify_one();
                        drop(older);
                    },
                );
                if let Err(error) = ended {
                    eprintln!("adb: Android's connections are taken no more: {error}");
                }
            })?;
        Ok(AdbLinks {
            waiting,
            stop,
            accepting: Some(accepting),
        })
    }

    /// Takes a connection to the guest's adbd, waiting at most `within` for the guest to have
    /// one open.
    pub fn take(&self, within: Duration) -> io::Result<Box<dyn BridgeStream>> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let (mut link, _) = self
                .waiting
                .came
                .wait_timeout_while(lock(&self.waiting.link), left, |link| link.is_none())
                .unwrap_or_else(|e| e.into_inner());
            let Some((mut connection, hold)) = link.take() else {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Android has no connection open for adb",
                ));
            };
            drop(link);
            // One the guest closed meanwhile does not take the byte, and the next one is waited
            // for.
            if connection.send(&[TAKEN]).is_ok() {
                return Ok(Box::new(LinkStream::new(connection, hold)?));
            }
        }
    }
}

impl Drop for AdbLinks {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
    }
}

/// A connection as the bridge copies it.
#[derive(Clone)]
struct LinkStream {
    reader: Arc<Mutex<Incoming>>,
    sender: Arc<Mutex<Box<dyn FrameSender>>>,
    closer: Closer,
}

struct Incoming {
    connection: Box<dyn Connection>,
    /// What came and was not read yet, from a transport that hands out what came as a whole.
    rest: Vec<u8>,
    /// Counts the connection for the accepting loop, until every handle on it is gone.
    _hold: Hold,
}

impl LinkStream {
    fn new(connection: Box<dyn Connection>, hold: Hold) -> io::Result<LinkStream> {
        let sender = connection
            .try_clone_sender()
            .ok_or_else(|| io::Error::other("the connection cannot be written while it is read"))?;
        let closer = connection.closer().map_err(io::Error::other)?;
        Ok(LinkStream {
            reader: Arc::new(Mutex::new(Incoming {
                connection,
                rest: Vec::new(),
                _hold: hold,
            })),
            sender: Arc::new(Mutex::new(sender)),
            closer,
        })
    }
}

impl Read for LinkStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut incoming = lock(&self.reader);
        if incoming.rest.is_empty() {
            match incoming.connection.recv_into(buf) {
                Some(Ok(read)) => return Ok(read),
                Some(Err(TransportError::Closed)) => return Ok(0),
                Some(Err(error)) => return Err(io::Error::other(error)),
                None => match incoming.connection.recv(None) {
                    Ok(came) => incoming.rest = came,
                    Err(TransportError::Closed) => return Ok(0),
                    Err(error) => return Err(io::Error::other(error)),
                },
            }
        }
        let count = buf.len().min(incoming.rest.len());
        buf[..count].copy_from_slice(&incoming.rest[..count]);
        incoming.rest.drain(..count);
        Ok(count)
    }
}

impl Write for LinkStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match lock(&self.sender).send(buf) {
            Ok(()) => Ok(buf.len()),
            Err(TransportError::Closed) => Err(io::ErrorKind::BrokenPipe.into()),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl BridgeStream for LinkStream {
    fn try_clone_stream(&self) -> io::Result<Box<dyn BridgeStream>> {
        Ok(Box::new(self.clone()))
    }

    fn shutdown_stream(&self) {
        self.closer.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb_bridge::AdbBridge;
    use dsa_transport::{memory, Connector};
    use std::net::TcpStream;

    const SOON: Duration = Duration::from_secs(10);

    #[test]
    fn fr20_an_adb_client_takes_the_connection_the_guest_has_open() {
        let (listener, mut guest) = memory::pair();
        let links = Arc::new(AdbLinks::start(Box::new(listener)).unwrap());
        let bridge = AdbBridge::start(0, Arc::new(move || links.take(SOON))).unwrap();
        for round in 0..2u8 {
            let mut link = guest.connect(SOON).unwrap();
            let mut adb = TcpStream::connect(bridge.address()).unwrap();
            assert_eq!(link.recv(Some(SOON)).unwrap(), [TAKEN]);
            adb.write_all(&[b'a', round]).unwrap();
            assert_eq!(link.recv(Some(SOON)).unwrap(), [b'a', round]);
            link.send(b"answer").unwrap();
            let mut answer = [0; 6];
            adb.read_exact(&mut answer).unwrap();
            assert_eq!(&answer, b"answer");
            // adbd's end is the client's.
            link.close();
            assert_eq!(adb.read(&mut answer).unwrap_or(0), 0);
        }
    }

    #[test]
    fn fr20_a_connection_the_guest_gave_up_is_not_handed_to_a_client() {
        let (listener, mut guest) = memory::pair();
        let links = AdbLinks::start(Box::new(listener)).unwrap();
        drop(guest.connect(SOON).unwrap());
        let taker = thread::spawn(move || links.take(SOON).map(|_| ()));
        let mut link = guest.connect(SOON).unwrap();
        assert_eq!(link.recv(Some(SOON)).unwrap(), [TAKEN]);
        taker.join().unwrap().unwrap();
    }

    #[test]
    fn fr20_without_a_connection_of_the_guest_a_client_is_told() {
        let (listener, _guest) = memory::pair();
        let links = AdbLinks::start(Box::new(listener)).unwrap();
        let Err(error) = links.take(Duration::ZERO) else {
            panic!("there is nothing to take");
        };
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    }
}

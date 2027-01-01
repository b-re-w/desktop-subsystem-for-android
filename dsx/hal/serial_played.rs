//! Ports that are played, for a kernel made to be tested: where no adapter is, as on CI's computers, a program
//! of the guest finds one all the same. Never in a build that ships.
//!
//! There are two, each of an adapter of its own. The first does what it is told by lines, and answers what it
//! was set to, so that the guest's program sees what reached the host:
//!
//! - `set`: the rate, the bits of data, the stop bits' 1 for two, the parity, the flow control and what is held.
//! - `opens`: how often it was opened. A second time while it is open is refused, as Windows refuses it.
//! - `leave`: the adapter is taken out.
//! - Any other line comes back.
//!
//! Another program has the second one.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::{Came, Line, Open, Port, Told, CTS, DSR, MOST};
use crate::plugged::Host;

type Tell = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    /// Whether the adapter was taken out.
    left: bool,
    is_open: bool,
    opens: u32,
    tell: Option<Tell>,
}

/// The computer whose ports these are.
#[derive(Clone, Default)]
pub struct Played(Arc<Mutex<State>>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn port(path: &str, serial: &str) -> Port {
    Port {
        path: path.into(),
        // The devices on USB that are played (usb_played.rs) have the same places: an adapter is one of them.
        vendor: 0x1209,
        product: 0x0001,
        modem: false,
        adapter: path.into(),
        interface: 0,
        name: "Played UART".into(),
        serial: serial.into(),
        label: format!("Played port ({serial})"),
    }
}

impl Played {
    /// Has `tell` called when the adapter is taken out.
    pub fn on_change(&self, tell: impl Fn() + Send + Sync + 'static) {
        lock(&self.0).tell = Some(Box::new(tell));
    }
}

impl Host for Played {
    type Item = Port;
    type Given = Arc<dyn Open>;
    const MOST: usize = MOST;

    fn now(&self) -> io::Result<Vec<Port>> {
        let first = (!lock(&self.0).left).then(|| port("played", "FIRST"));
        Ok(first.into_iter().chain([port("taken", "SECOND")]).collect())
    }

    fn open(&self, port: &Port) -> io::Result<Arc<dyn Open>> {
        let mut state = lock(&self.0);
        if port.path != "played" || state.is_open {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        state.is_open = true;
        state.opens += 1;
        Ok(Arc::new(Opened {
            host: self.clone(),
            wire: Mutex::new(Wire {
                comes: [Ok((Came::Holds(CTS | DSR), Vec::new()))].into(),
                ..Wire::default()
            }),
            bell: Condvar::new(),
        }))
    }

    fn frame(shown: &[(u32, Port)]) -> Vec<u8> {
        Told::Ports(shown).frame()
    }
}

#[derive(Default)]
struct Wire {
    comes: VecDeque<io::Result<(Came, Vec<u8>)>>,
    told: Vec<u8>,
    line: Option<Line>,
    holds: u8,
    ended: bool,
}

struct Opened {
    host: Played,
    wire: Mutex<Wire>,
    bell: Condvar,
}

impl Opened {
    fn answer(&self, told: &str, wire: &mut Wire) -> String {
        match told {
            "set" => match wire.line {
                Some(line) => format!(
                    "{} {} {} {} {} {}",
                    line.rate,
                    line.bits,
                    u8::from(line.two_stops),
                    line.parity as u8,
                    u8::from(line.flow),
                    wire.holds
                ),
                None => "never".into(),
            },
            "opens" => lock(&self.host.0).opens.to_string(),
            other => other.to_owned(),
        }
    }
}

impl Open for Opened {
    fn set(&self, line: Line) -> io::Result<()> {
        lock(&self.wire).line = Some(line);
        Ok(())
    }

    fn hold(&self, holds: u8) -> io::Result<()> {
        lock(&self.wire).holds = holds;
        Ok(())
    }

    fn hold_down(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    fn rest(&self, _: bool) -> io::Result<()> {
        Ok(())
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut wire = lock(&self.wire);
        let wire = &mut *wire;
        let mut leaves = false;
        wire.told.extend(bytes);
        wire.comes
            .push_back(Ok((Came::Written(bytes.len()), Vec::new())));
        while let Some(end) = wire.told.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = wire.told.drain(..=end).collect();
            let told = String::from_utf8_lossy(&line[..end]).into_owned();
            if told == "leave" {
                leaves = true;
                wire.comes
                    .push_back(Err(io::ErrorKind::NotConnected.into()));
                continue;
            }
            let mut answer = self.answer(&told, wire).into_bytes();
            answer.push(b'\n');
            for piece in answer.chunks(super::PIECE) {
                let came = Came::Bytes(piece.len());
                wire.comes.push_back(Ok((came, piece.to_vec())));
            }
        }
        self.bell.notify_all();
        if leaves {
            let tell = {
                let mut state = lock(&self.host.0);
                state.left = true;
                state.tell.take()
            };
            // The list asks for what there is, which takes the lock above.
            if let Some(tell) = tell {
                tell();
            }
        }
        Ok(())
    }

    fn next(&self, into: &mut [u8]) -> io::Result<Came> {
        let mut wire = lock(&self.wire);
        loop {
            if wire.ended {
                return Ok(Came::End);
            }
            if let Some(came) = wire.comes.pop_front() {
                let (came, bytes) = came?;
                into[..bytes.len()].copy_from_slice(&bytes);
                return Ok(came);
            }
            wire = self.bell.wait(wire).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn end(&self) {
        lock(&self.wire).ended = true;
        self.bell.notify_all();
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        lock(&self.host.0).is_open = false;
    }
}

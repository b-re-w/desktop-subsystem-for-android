//! Connections between a program of the guest and a program of the host.
//!
//! The guest's program asks its kernel for one by name, and has a stream socket. What it sends
//! is copied once, into the room this file keeps for the host to take it from, and what comes
//! is copied once out of such room: the kernel is in this process, so it is told where the
//! bytes are instead of being handed them. Nothing waits here. Whatever the host does for a
//! connection it does in its own time, and the kernel is told by an interrupt that there is
//! something to look at.
//!
//! How the host carries the bytes is its own (`links.mingw.rs`: a named pipe).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

#[cfg(windows)]
#[path = "links.mingw.rs"]
mod host;
#[cfg(not(windows))]
mod host {
    //! No guest process runs on these hosts yet, so nothing asks for a connection.
    use super::{Link, Program};
    use std::sync::Arc;

    pub(super) fn carry(link: &Arc<Link>, _: &Program) {
        link.refused();
    }
}

/// How many bytes wait in each direction at most.
pub const ROOM: usize = 64 * 1024;

/// What a connection is in now, for the kernel: its `HOSTED_LINK_*`.
pub const BYTES: u64 = 1;
/// More can be sent.
pub const SPACE: u64 = 2;
/// The host's program answered.
pub const MADE: u64 = 4;
/// Nothing comes after the bytes that wait.
pub const ENDED: u64 = 8;
/// What is sent goes nowhere.
pub const BROKEN: u64 = 16;

/// Who runs a program of the host that the guest reaches. Anyone may have taken its place, so the
/// host is asked whose the place is before the guest has the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeper {
    /// The user this process runs for.
    User,
    /// The host's own service, as whom no user's program can run.
    Service,
}

/// A program of the host that the guest can reach.
#[derive(Debug, Clone)]
pub struct Program {
    /// What the guest calls it.
    pub name: String,
    /// Where it answers: on Windows, the whole name of a named pipe.
    pub place: String,
    pub keeper: Keeper,
}

/// Takes the bytes of one connection between this process's memory and the host. Each call
/// starts something and returns whether it was started; [`Link::came`] or [`Link::went`] then
/// says once how it ended, from a thread of the host's, never from inside the call. The memory is
/// the connection's, which the carrier keeps until then.
trait Carrier: Send + Sync {
    fn read(&self, link: &Arc<Link>, to: *mut u8, room: usize) -> bool;
    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> bool;
    /// Has what was started end soon.
    fn cancel(&self);
    /// The other side sees the end. Nothing that was started goes on.
    fn close(&self);
}

/// Bytes that wait, round and round in the same memory.
struct Ring {
    bytes: Box<[u8]>,
    from: usize,
    length: usize,
}

impl Ring {
    fn new() -> Self {
        Self {
            bytes: vec![0; ROOM].into(),
            from: 0,
            length: 0,
        }
    }

    /// The first of the bytes that wait, as many as lie together.
    fn waiting(&mut self) -> (*mut u8, usize) {
        let together = self.length.min(ROOM - self.from);
        (self.at(self.from), together)
    }

    /// Where the next bytes go, as much as lies together.
    fn space(&mut self) -> (*mut u8, usize) {
        let end = (self.from + self.length) % ROOM;
        let together = (ROOM - self.length).min(ROOM - end);
        (self.at(end), together)
    }

    fn at(&mut self, offset: usize) -> *mut u8 {
        // SAFETY: an offset into the memory.
        unsafe { self.bytes.as_mut_ptr().add(offset) }
    }

    fn put(&mut self, count: usize) {
        self.length += count.min(ROOM - self.length);
    }

    fn take(&mut self, count: usize) {
        let count = count.min(self.length);
        self.from = (self.from + count) % ROOM;
        self.length -= count;
    }
}

struct State {
    out: Ring,
    back: Ring,
    reading: bool,
    writing: bool,
    made: bool,
    /// The guest's side is done: it ends once what it sent is on its way.
    over: bool,
    ended: bool,
    broken: bool,
    closed: bool,
}

/// One connection.
struct Link {
    number: u64,
    links: Weak<Shared>,
    carrier: std::sync::OnceLock<Box<dyn Carrier>>,
    state: Mutex<State>,
}

#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only a host that carries bytes says how it went")
)]
impl Link {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The host's program answered.
    fn answered(self: &Arc<Self>, carrier: Box<dyn Carrier>) {
        let _ = self.carrier.set(carrier);
        let mut state = self.state();
        state.made = true;
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// There is no such program, or it takes no one.
    fn refused(&self) {
        let mut state = self.state();
        state.ended = true;
        state.broken = true;
        drop(state);
        self.tell();
    }

    /// What [`Carrier::read`] started ended: so many bytes are there, 0 for the stream's end.
    fn came(self: &Arc<Self>, count: usize) {
        let mut state = self.state();
        state.reading = false;
        state.back.put(count);
        if count == 0 {
            state.ended = true;
            state.broken = true;
        }
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// What [`Carrier::write`] started ended: so many bytes went, 0 when none can any more.
    fn went(self: &Arc<Self>, count: usize) {
        let mut state = self.state();
        state.writing = false;
        let was_full = state.out.length == ROOM;
        state.out.take(count);
        if count == 0 {
            state.broken = true;
        }
        let broken = state.broken;
        self.go_on(&mut state);
        drop(state);
        if was_full || broken {
            self.tell();
        }
    }

    /// Starts what there is to do for the connection as it is now.
    fn go_on(self: &Arc<Self>, state: &mut State) {
        let Some(carrier) = self.carrier.get() else {
            return;
        };
        if !state.broken && !state.writing && state.out.length > 0 {
            let (from, length) = state.out.waiting();
            state.writing = carrier.write(self, from, length);
            state.broken |= !state.writing;
        }
        let all_went = !state.writing && (state.broken || state.out.length == 0);
        if state.over && all_went && !(state.ended && state.broken) {
            state.ended = true;
            state.broken = true;
            carrier.cancel();
        }
        if !state.ended && !state.reading && state.back.length < ROOM {
            let (to, room) = state.back.space();
            state.reading = carrier.read(self, to, room);
            if !state.reading {
                state.ended = true;
                state.broken = true;
            }
        }
        if state.ended && state.broken && !state.reading && !state.writing && !state.closed {
            state.closed = true;
            carrier.close();
        }
    }

    /// Has the kernel look at the connection again.
    fn tell(&self) {
        if let Some(links) = self.links.upgrade() {
            links.news().insert(self.number);
            (links.raise)();
        }
    }
}

struct Shared {
    open: Mutex<(u64, BTreeMap<u64, Arc<Link>>)>,
    news: Mutex<BTreeSet<u64>>,
    raise: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn open(&self) -> MutexGuard<'_, (u64, BTreeMap<u64, Arc<Link>>)> {
        self.open.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn news(&self) -> MutexGuard<'_, BTreeSet<u64>> {
        self.news.lock().unwrap_or_else(|held| held.into_inner())
    }
}

/// The connections of one kernel.
pub struct Links {
    programs: Vec<Program>,
    shared: Arc<Shared>,
}

impl Links {
    /// `raise` is called, on any thread, when [`Links::news`] has something.
    pub fn new(programs: &[Program], raise: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            programs: programs.to_vec(),
            shared: Arc::new(Shared {
                open: Mutex::default(),
                news: Mutex::default(),
                raise: Box::new(raise),
            }),
        }
    }

    /// What the guest calls the host's program `index`, counted from 0.
    pub fn name(&self, index: usize) -> Option<&str> {
        (self.programs.get(index)).map(|program| program.name.as_str())
    }

    /// Begins a connection to the host's program of that name, and returns its number. Its state
    /// says [`MADE`] when the program answered, and [`ENDED`] without it when none did.
    pub fn open(&self, name: &[u8]) -> io::Result<u64> {
        let program = (self.programs.iter())
            .find(|known| known.name.as_bytes() == name)
            .ok_or(io::ErrorKind::NotFound)?;
        let link = {
            let mut open = self.shared.open();
            open.0 += 1;
            let link = Arc::new(Link {
                number: open.0,
                links: Arc::downgrade(&self.shared),
                carrier: std::sync::OnceLock::new(),
                state: Mutex::new(State {
                    out: Ring::new(),
                    back: Ring::new(),
                    reading: false,
                    writing: false,
                    made: false,
                    over: false,
                    ended: false,
                    broken: false,
                    closed: false,
                }),
            });
            open.1.insert(link.number, link.clone());
            link
        };
        host::carry(&link, program);
        Ok(link.number)
    }

    fn link(&self, link: u64) -> Option<Arc<Link>> {
        self.shared.open().1.get(&link).cloned()
    }

    /// [`BYTES`], [`SPACE`], [`MADE`], [`ENDED`] and [`BROKEN`], those that hold.
    pub fn state(&self, link: u64) -> u64 {
        let Some(link) = self.link(link) else {
            return ENDED | BROKEN;
        };
        let state = link.state();
        [
            (state.back.length > 0, BYTES),
            (state.out.length < ROOM, SPACE),
            (state.made, MADE),
            (state.ended, ENDED),
            (state.broken, BROKEN),
        ]
        .into_iter()
        .filter_map(|(holds, bit)| holds.then_some(bit))
        .sum()
    }

    /// Where to put bytes to be sent, and how many. They go with [`Links::sent`]; until then
    /// nobody else touches that memory.
    pub fn space(&self, link: u64) -> (*mut u8, usize) {
        (self.link(link)).map_or((ptr::null_mut(), 0), |link| link.state().out.space())
    }

    pub fn sent(&self, link: u64, count: usize) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            state.out.put(count);
            link.go_on(&mut state);
        }
    }

    /// Where bytes that came are, and how many. They stay until [`Links::taken`].
    pub fn waiting(&self, link: u64) -> (*const u8, usize) {
        (self.link(link)).map_or((ptr::null(), 0), |link| {
            let (at, length) = link.state().back.waiting();
            (at.cast_const(), length)
        })
    }

    pub fn taken(&self, link: u64, count: usize) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            state.back.take(count);
            link.go_on(&mut state);
        }
    }

    /// The guest's side sends nothing more and takes nothing more. What it sent still goes, and
    /// then the host's program sees the end.
    pub fn end(&self, link: u64) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            state.over = true;
            link.go_on(&mut state);
        }
    }

    /// As [`Links::end`], and the number means nothing any more.
    pub fn close(&self, link: u64) {
        self.end(link);
        self.shared.open().1.remove(&link);
        self.shared.news().remove(&link);
    }

    /// Takes the numbers of connections to look at again, as many as fit; how many.
    pub fn news(&self, links: &mut [u64]) -> usize {
        let mut news = self.shared.news();
        let mut count = 0;
        for slot in links {
            let Some(link) = news.pop_first() else { break };
            *slot = link;
            count += 1;
        }
        count
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        // The guest is gone, so nobody takes what comes or waits for what went.
        let open = std::mem::take(&mut self.shared.open().1);
        for link in open.into_values() {
            let mut state = link.state();
            state.over = true;
            state.broken = true;
            link.go_on(&mut state);
            if let Some(carrier) = link.carrier.get() {
                carrier.cancel();
            }
        }
    }
}

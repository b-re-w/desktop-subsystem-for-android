//! How the kernel's process starts a guest process on Windows and reaches it: the host process
//! runs the guest's code in a compartment, and is handed handles of its own to the pieces of
//! the pool it maps, to its threads' channels and to its line of stops.

use super::{ask_socket, Control, Watch};
use crate::names;
use crate::tie::Tie;
use crate::Start;
use dsx_memory::{Changes, Peer, Pool, PAGE, VIEW};
use dsx_syscall::channel::{Names, Socket};
use dsx_syscall::{Channel, Reply, Stops};
use std::collections::BTreeMap;
use std::io::{Result, Write};
use std::os::windows::io::{IntoRawHandle, OwnedHandle};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};

/// A guest process, from the kernel's side.
pub struct Guest {
    /// The channel of the process's first thread.
    pub channel: Arc<Channel>,
    /// The process's queue of address space changes. The kernel pushes a change here and
    /// then answers the thread; the thread applies what is queued before its code runs.
    pub changes: Changes,
    peer: Peer,
    /// The host's number of the process.
    pid: u32,
    /// Where the process's own pages are: the page at byte `at` of the pool is at `own_at + at`.
    own_at: u64,
    /// The pieces of the pool the process was given ([`Guest::give_piece`]): where each is, and
    /// its number in the kernel's process ([`Pool::piece`]).
    pieces: Mutex<BTreeMap<u64, u64>>,
    /// The process lives while this does: it ends when the kernel's side drops it, and when
    /// the kernel's process ends, however that happens.
    _tie: Tie,
    /// The process's control channel.
    control: Control,
    /// The process's line of stops.
    stops: Stops,
    /// The process's end, and the channels of its threads that it closes.
    watch: Watch,
}

impl Guest {
    /// Starts `program`, the host process of a guest process, over `pool`. The process's
    /// queue of changes is in `changes_pages` committed, zeroed pages of the pool from
    /// `changes_at`.
    ///
    /// The process is given handles of its own to the piece of the pool that holds its queue,
    /// to its first thread's channel and to its line of stops, and inherits none. It maps no
    /// other piece of the pool until it is given one through its queue. Its first thread then sends [`dsx_syscall::Request::Start`] and
    /// waits for its registers.
    pub fn start(
        program: &Path,
        pool: &Arc<Pool>,
        changes_at: u64,
        changes_pages: u64,
    ) -> Result<Self> {
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let control = Arc::new(Channel::create(Channel::SPIN)?);
        let stops = Stops::create()?;
        let mut child = Command::new(program).stdin(Stdio::piped()).spawn()?;
        let pid = child.id();
        let line = (&*channel, &*control, &stops);
        // The tie comes before the process is told what it is: it runs nothing of a guest
        // that it could go on with alone.
        let handed = Tie::of(&child).and_then(|tie| {
            hand_over(&mut child, pool, line, changes_at, changes_pages).map(|peer| (peer, tie))
        });
        let ((peer, own_at, queue_piece), tie) = match handed {
            Ok(handed) => handed,
            Err(error) => {
                // A process that was not told what it is has nothing to run.
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        // When the process ends, for whatever reason, no thread of the kernel that waits for
        // a request of one of its threads must wait for ever.
        let watch = Watch::start(child, &[&channel, &control])?;
        Ok(Self {
            channel,
            changes: Changes::new(pool.clone(), changes_at, changes_pages),
            peer,
            pid,
            own_at,
            pieces: Mutex::new(BTreeMap::from([queue_piece])),
            _tie: tie,
            control: Control::new(control),
            stops,
            watch,
        })
    }

    /// Reads the bytes of the process's own memory that stand for those from byte `at` of the
    /// pool into `into`, inside one page. A page the process has not taken yet is there as zeros
    /// first, as it would be when the process takes it.
    pub fn own_read(&self, at: u64, into: &mut [u8]) -> Result<()> {
        let address = self.own_at + at;
        if self.peer.read(address, into).is_err() {
            self.own_have(at)?;
            self.peer.read(address, into)?;
        }
        Ok(())
    }

    /// As [`Guest::own_read`], writing `bytes` there.
    pub fn own_write(&self, at: u64, bytes: &[u8]) -> Result<()> {
        let address = self.own_at + at;
        if self.peer.write(address, bytes).is_err() {
            self.own_have(at)?;
            self.peer.write(address, bytes)?;
        }
        Ok(())
    }

    /// Whether the process has the piece of the pool at `at` whose number is `made`.
    pub fn has_piece(&self, at: u64, made: u64) -> bool {
        self.pieces().get(&at) == Some(&made)
    }

    /// Gives the process a handle of its own to the piece at `at` of the pool, whose handle here
    /// is `handle` and whose number is `made`, and returns its value there. The process maps
    /// it when it applies the [`dsx_memory::Change::Give`] that carries it, and closes it on the
    /// [`dsx_memory::Change::Take`] that follows when the piece goes.
    pub fn give_piece(&self, at: u64, handle: usize, made: u64) -> Result<u64> {
        let theirs = self.peer.give(handle)?;
        self.pieces().insert(at, made);
        Ok(theirs as u64)
    }

    /// Forgets the piece at `at` if it is the one numbered `made`, and says whether it was: the
    /// process is then to let go of it.
    pub fn piece_gone(&self, at: u64, made: u64) -> bool {
        let mut pieces = self.pieces();
        if pieces.get(&at) != Some(&made) {
            return false;
        }
        pieces.remove(&at);
        true
    }

    /// Where each piece of the pool is that the process was given.
    pub fn given(&self) -> Vec<u64> {
        self.pieces().keys().copied().collect()
    }

    /// Whether the process has a piece of the pool at `at`, whichever it is.
    pub fn has_any_piece(&self, at: u64) -> bool {
        self.pieces().contains_key(&at)
    }

    /// Forgets the piece at `at`, whatever it was: the process lets go of it.
    pub fn piece_taken(&self, at: u64) {
        self.pieces().remove(&at);
    }

    fn pieces(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, u64>> {
        self.pieces.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Has the process's own page for byte `at` of the pool be there. One that is keeps what is
    /// in it, so this is the same as the process taking it itself.
    fn own_have(&self, at: u64) -> Result<()> {
        self.peer.commit(self.own_at + at / PAGE * PAGE, PAGE)
    }

    /// Asks the thread that said `place` in its [`dsx_syscall::Request::Start`] to stop. If
    /// its code runs, it leaves it and says [`dsx_syscall::Request::Stopped`] on its channel;
    /// if it is on its way to the kernel or waits there, that follows the request it makes or
    /// has made. This returns at once, and the thread's request is the news that it stopped.
    ///
    /// It is how the kernel reaches a thread that asks for nothing: to hand it a signal, or
    /// to have it take a change of its address space that another thread made.
    pub fn stop(&self, place: u32) {
        self.stops.stop(place as usize);
    }

    /// Starts another thread of the process and returns its channel. The new thread sends
    /// [`dsx_syscall::Request::Start`] on it and waits for its registers.
    ///
    /// The process is asked on its control channel ([`Control`]).
    pub fn thread(&self) -> Result<Arc<Channel>> {
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let handles = give(&self.peer, &channel)?;
        self.watch.add(&channel);
        if !self.control.ask(Reply::Spawn(handles)) {
            return Err(std::io::Error::other(
                "the guest process does not take new threads",
            ));
        }
        Ok(channel)
    }

    /// Has the process apply what is queued in [`Guest::changes`] and returns when it did:
    /// the changes then hold for all its threads, also for those whose code runs, which go on
    /// running. `false` when the process is gone, and with it whatever its threads had.
    pub fn settle(&self) -> bool {
        self.control.settle()
    }

    /// Gives the process a handle of its own to the file that this process's `file` names
    /// ([`dsx_memory::FileMemory::handle`]), and returns its value there.
    pub fn give_file(&self, file: u32) -> Result<u32> {
        // Only the low half of a handle means anything, in a program of either width.
        Ok(self.peer.give(file as usize)? as u32)
    }

    /// Takes back what [`Guest::give_file`] gave. The process applied the changes
    /// ([`Guest::settle`]) that detach the last page of the file.
    pub fn take_file(&self, file: u32) {
        self.peer.take(file as usize);
    }

    /// Asks for a socket of the process's on `channel`, whose thread waits for the kernel's
    /// answer, and returns a handle of this process's own to it. The thread waits again then.
    pub fn socket(&self, channel: &Channel, kind: Socket) -> Result<usize> {
        self.peer.fetch(ask_socket(channel, kind)?)
    }

    /// Has the process answer names that a program asks for, in datagrams or in a stream, and
    /// returns the kernel's end of the pipe they go over: each question and each answer behind
    /// its length in two bytes. The end comes when the process cannot answer.
    pub fn names(&self, datagrams: bool) -> Result<OwnedHandle> {
        let (ours, theirs) = names::pair()?;
        let pipe = self.peer.give(names::value(&theirs))?;
        if !self.control.ask(Reply::Names(Names { pipe, datagrams })) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        Ok(ours)
    }

    /// Has the process find the way for the requests that a program sends to a proxy, and returns
    /// the kernel's end of the pipe they go over ([`dsx_kernel::links::Links::through`]).
    pub fn proxy(&self) -> Result<OwnedHandle> {
        let (ours, theirs) = names::pair()?;
        let pipe = self.peer.give(names::value(&theirs))?;
        if !self.control.ask(Reply::Proxy(pipe)) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        Ok(ours)
    }

    /// Has the process write where it shows the kernel's memory and host files
    /// (`dsx_memory::views`), and returns the kernel's end of the pipe it writes them to. The
    /// process closes its end once written.
    pub fn views(&self) -> Result<OwnedHandle> {
        let (ours, theirs) = names::pair()?;
        let pipe = self.peer.give(names::value(&theirs))?;
        if !self.control.ask(Reply::Views(pipe)) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        Ok(ours)
    }

    /// A handle of this process's own to what the process has as `handle`.
    pub fn fetch(&self, handle: usize) -> Result<usize> {
        self.peer.fetch(handle)
    }

    /// Waits for the process to end and returns how it ended.
    pub fn wait(self) -> Result<ExitStatus> {
        self.watch.wait()
    }
}

/// The guest process as the host's bookkeeping of the guest's processes reaches it.
impl crate::guests::Process for Guest {
    fn channel(&self) -> Arc<Channel> {
        self.channel.clone()
    }

    fn thread(&self) -> Result<Arc<Channel>> {
        Guest::thread(self)
    }

    fn settle(&self) -> bool {
        Guest::settle(self)
    }

    fn stop(&self, place: u32) {
        Guest::stop(self, place)
    }

    fn own_read(&self, at: u64, _guest: u64, into: &mut [u8]) -> Result<()> {
        Guest::own_read(self, at, into)
    }

    fn own_write(&self, at: u64, _guest: u64, bytes: &[u8]) -> Result<()> {
        Guest::own_write(self, at, bytes)
    }

    fn give_file(&self, file: u32) -> Result<u32> {
        Guest::give_file(self, file)
    }

    fn take_file(&self, file: u32) {
        Guest::take_file(self, file)
    }

    fn holds_piece(&self, pool: &Pool, piece: u64) -> bool {
        (pool.piece(piece)).is_some_and(|(_, made)| self.has_piece(piece, made))
    }

    fn piece_to_give(&self, pool: &Pool, piece: u64) -> Option<(usize, u64)> {
        if pool.piece(piece).is_none() {
            // The kernel committed the pages before it named them; a piece that went since
            // is made again, as the kernel's own touch would.
            let _ = pool.commit(piece, VIEW.min(pool.len() - piece));
        }
        (pool.piece(piece)).filter(|&(_, made)| !self.has_piece(piece, made))
    }

    fn give_piece(&self, piece: u64, handle: usize, made: u64) -> Result<u64> {
        Guest::give_piece(self, piece, handle, made)
    }

    fn has_any_piece(&self, piece: u64) -> bool {
        Guest::has_any_piece(self, piece)
    }

    fn piece_taken(&self, piece: u64) {
        Guest::piece_taken(self, piece)
    }

    fn piece_gone(&self, piece: u64, made: u64) -> bool {
        Guest::piece_gone(self, piece, made)
    }

    fn given(&self) -> Vec<u64> {
        Guest::given(self)
    }

    fn socket(&self, channel: &Channel, kind: Socket) -> Result<usize> {
        Guest::socket(self, channel, kind)
    }

    fn names(&self, datagrams: bool) -> Result<usize> {
        Ok(Guest::names(self, datagrams)?.into_raw_handle() as usize)
    }

    fn proxy(&self) -> Result<usize> {
        Ok(Guest::proxy(self)?.into_raw_handle() as usize)
    }

    fn views(&self) -> (u32, Result<Vec<dsx_memory::views::View>>) {
        let views = Guest::views(self)
            .and_then(|pipe| dsx_memory::views::decode(&mut std::fs::File::from(pipe)));
        (self.pid, views)
    }

    fn fetch(&self, handle: usize) -> Result<usize> {
        Guest::fetch(self, handle)
    }
}

/// The process's own handles of `channel`.
fn give(peer: &Peer, channel: &Channel) -> Result<[usize; 3]> {
    let [call, kernel, caller] = channel.handles();
    Ok([peer.give(call)?, peer.give(kernel)?, peer.give(caller)?])
}

/// Gives the new process its handles and tells it what they are.
fn hand_over(
    child: &mut Child,
    pool: &Pool,
    (channel, control, stops): (&Channel, &Channel, &Stops),
    changes_at: u64,
    changes_pages: u64,
) -> Result<(Peer, u64, (u64, u64))> {
    let peer = Peer::of(child)?;
    // The addresses take no memory: the process commits a page there when it is its own.
    let own_at = peer.reserve(pool.len())?;
    let piece = changes_at - changes_at % VIEW;
    if changes_at % VIEW + changes_pages * PAGE > VIEW {
        return Err(std::io::Error::other(
            "a guest process's queue of changes is not inside one piece of the pool",
        ));
    }
    let (handle, made) = pool
        .piece(piece)
        .ok_or_else(|| std::io::Error::other("the queue's pages are not committed"))?;
    let start = Start {
        pool: peer.give(handle)?,
        pool_len: pool.len(),
        channel: give(&peer, channel)?,
        control: give(&peer, control)?,
        stops: {
            let [marks, asked] = stops.handles();
            [peer.give(marks)?, peer.give(asked)?]
        },
        changes_at,
        changes_pages,
        own_at,
    };
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("the new process has no input"))?;
    input.write_all(start.to_line().as_bytes())?;
    Ok((peer, own_at, (piece, made)))
}

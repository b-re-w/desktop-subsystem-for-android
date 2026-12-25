//! The two threads of a guest process that act for the kernel's process ([`crate::errands`]), and what
//! it has them do: the [`Mapper`] changes the process's memory map, and the [`Leader`], the process's
//! first thread, holds the descriptors that the guest's threads have, and makes those threads.
//!
//! They are two because of what each has to hold. To map a page of the kernel's memory a thread needs
//! a descriptor of all of it, which no guest thread may ever name. The mapper has a descriptor table of
//! its own for that. The guest's threads share the leader's, where a call that passes finds the
//! descriptor its guest was passed ([`dsx_syscall::pass`]). Of the process's own there are only those
//! the leader needs, above every number that a guest thread's filter lets it name.
//!
//! Neither has a stack or a word that the guest's code could change, and nothing is taken from what
//! the process's memory says without a look from outside: the number of a descriptor that came is
//! looked up in the process itself, and so is the thread that was made.

use crate::errands::{Errands, Theirs, CONTROL_LEN, LARGE, ORDERS_MOST};
use crate::handover::{pair, receive, send};
use crate::layout::{
    CHANNEL, PAGE, SIGNAL_STACK, STACK, THREAD_CHANNEL, THREAD_PAGES, THREAD_SIGNAL_STACK,
    THREAD_STACK,
};
use dsx_memory::calls::{move_whole_or_by_page, protection, within_file, NO_ACCESS};
use dsx_memory::outside::Outside;
use dsx_memory::{Access, Calls, Looked, Peer, Pool, Shows};
use dsx_syscall::channel::Socket;
use dsx_syscall::pass::{Filters, LENT};
use dsx_syscall::trap::CODE_AT;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{fence, AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};

/// The numbers the process has its own descriptors by, counted from the first that is its own
/// ([`dsx_syscall::trap::own_descriptors`]).
///
/// Where it reports what goes wrong while it starts.
pub(crate) const REPORT: u64 = 0;
/// The leader's end of its pipe and of its socket.
pub(crate) const LEADER_ANSWERS: u64 = 1;
pub(crate) const LEADER_SOCKET: u64 = 2;
/// A descriptor that no read, write or request takes, which stands where one of the guest's was
/// ([`Leader::take_back`]).
pub(crate) const REFUSES: u64 = 3;
/// The file with the channels of the process's threads, whose pages each thread has mapped anyway.
pub(crate) const CHANNELS: u64 = 4;
/// The mapper's own, which only its table keeps: its ends, the pool, and a file with no bytes.
pub(crate) const MAPPER_ANSWERS: u64 = 5;
pub(crate) const MAPPER_SOCKET: u64 = 6;
pub(crate) const POOL: u64 = 7;
pub(crate) const EMPTY: u64 = 8;
/// The bell's distance down from there: the last of the numbers that are lent.
pub(crate) const BELL_BELOW: u64 = 1;

/// The number a descriptor has that comes to the mapper: the lowest, which nothing else has there.
const COMES: u64 = 0;
/// The mapper's number of the first file it is given to map ([`Calls::give_file`]).
const FILES: u64 = 1;

/// The most bytes copied by one call. A result further on is only said to be large.
const COPY_MOST: u64 = 4 << 20;
const _: () = assert!(COPY_MOST < LARGE);

/// The most bytes copied by orders that nothing waits for, a page by each. The call's result is not
/// looked at then: the host's kernel copies a page whole or says an error, as nothing but its end can
/// be missing between one page and a file's.
const COPY_ALONG: u64 = 16 * PAGE;

/// The most runs of guest threads that one errand takes away: they fit in its page.
pub(crate) const RUNS_MOST: usize = 32;
const _: () = assert!(RUNS_MOST < ORDERS_MOST);

/// `mmap` of `len` bytes at `at`, in place of what is there: of the file that the thread has as its
/// number and from its byte in `file`, or of memory (`None`).
fn show(
    at: u64,
    len: u64,
    protection: libc::c_int,
    flags: libc::c_int,
    file: Option<(u64, u64)>,
) -> [u64; 6] {
    let (file, from) = file.unwrap_or((u64::MAX, 0));
    [
        at,
        len,
        protection as u64,
        (flags | libc::MAP_FIXED) as u64,
        file,
        from,
    ]
}

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

fn failed(error: i32) -> Error {
    Error::from_raw_os_error(error)
}

/// One of the two threads, and the socket that descriptors go to it over.
struct Hand {
    errands: Errands,
    socket: OwnedFd,
    /// Its number of the socket's other end.
    theirs: RawFd,
    /// Where the process has its pages.
    pages_at: u64,
    /// Where the host's kernel leaves the number of a descriptor that came.
    control: u64,
}

/// What a guest process is given for one of the two.
pub(crate) struct Given {
    pub(crate) errands: Theirs,
    pub(crate) socket: OwnedFd,
}

impl Hand {
    fn new(theirs: u64, pages_at: u64, control: u64) -> Result<(Self, Given)> {
        let (errands, given) = Errands::new()?;
        let (socket, other) = pair()?;
        let hand = Self {
            errands,
            socket,
            theirs: theirs as RawFd,
            pages_at,
            control,
        };
        let given = Given {
            errands: given,
            socket: other,
        };
        Ok((hand, given))
    }

    /// Has the thread take a descriptor of `file`. Returns where its number is
    /// ([`Errands::take`]).
    fn take(&self, file: RawFd) -> Result<u64> {
        send(&self.socket, &[0], Some(file))?;
        self.errands.take(self.theirs, self.pages_at, self.control)
    }

    fn close(&self, number: u64) -> Result<()> {
        let closed = self.errands.call(libc::SYS_close, [number, 0, 0, 0, 0, 0]);
        closed.map(|_| ())
    }
}

/// The bytes at the bottom of the first thread's stack, which nothing uses once that is the leader, that
/// take the number of a descriptor that came: the leader's, then the mapper's.
const CONTROLS: [u64; 2] = [0, 64];
const _: () = assert!(CONTROLS[1] as usize >= CONTROL_LEN && STACK > 2 * CONTROLS[1]);

/// The thread that changes the process's memory map. Whoever has it do anything holds the process's
/// address space.
pub(crate) struct Mapper {
    hand: Hand,
    own_from: u64,
    pool: Arc<Pool>,
    /// This process's descriptors of the files it was given.
    files: Mutex<BTreeMap<u32, RawFd>>,
    /// What the process offered before anything of the guest's ran ([`offer`]), until it is taken.
    offered: OnceLock<Mutex<Option<Outside>>>,
}

/// Has the kernel's process change the memory of the calling process by itself from now on, where the
/// host lets it ([`dsx_memory::outside`]). The mapper's socket is the process's `socket`, over which
/// nothing went yet. No descriptor of it stays here. Whether the right to write is changed so too.
pub(crate) fn offer(socket: &OwnedFd) -> Result<bool> {
    let Ok(memory) = dsx_memory::outside::offer() else {
        // The mapper does all of it then.
        return Ok(false);
    };
    let protects = memory.protects();
    send(
        socket,
        &[u8::from(protects)],
        Some(memory.descriptor().as_raw_fd()),
    )?;
    Ok(protects)
}

impl Mapper {
    /// For a process whose own descriptors begin at `own_from`, whose pages for this thread are at
    /// `pages_at` and whose first thread's stack is at `stack_at`.
    pub(crate) fn new(
        pool: &Arc<Pool>,
        own_from: u64,
        pages_at: u64,
        stack_at: u64,
    ) -> Result<(Self, Given)> {
        let control = stack_at + CONTROLS[1];
        let (hand, given) = Hand::new(own_from + MAPPER_SOCKET, pages_at, control)?;
        let mapper = Self {
            hand,
            own_from,
            pool: pool.clone(),
            files: Mutex::default(),
            offered: OnceLock::new(),
        };
        Ok((mapper, given))
    }

    /// What the process offered ([`offer`]). It did before the thread made its first call, which this is
    /// called after.
    fn offered(&self) -> MutexGuard<'_, Option<Outside>> {
        locked(self.offered.get_or_init(|| {
            // SAFETY: the socket is this value's.
            let first = unsafe { receive(self.hand.socket.as_raw_fd(), 0, true) };
            let outside =
                |(said, memory): ([u8; 4], Option<_>)| Some(Outside::of(memory?, said[0] != 0));
            Mutex::new(first.and_then(outside))
        }))
    }

    /// What the process's address space has its calls made by: this, and the kernel's process itself for
    /// what the process lets it do from outside.
    pub(crate) fn calls(self: &Arc<Self>) -> Box<dyn Calls> {
        // The host refuses every mapping below its own first address, also one with nothing in it. It is
        // the same for each process.
        static LOWEST: OnceLock<u64> = OnceLock::new();
        let lowest = *LOWEST.get_or_init(crate::guest::lowest);
        let (from, to) = crate::registers::addresses();
        let it = self.clone();
        Box::new(Looked::new(
            Box::new(Maps(self.clone())),
            from.max(lowest)..to,
            Box::new(move || it.offered().take()),
        ))
    }

    fn errands(&self) -> &Errands {
        &self.hand.errands
    }

    /// The call that `error` is of ([`Errands::named`]).
    pub(crate) fn named(&self, error: &Error) -> Option<String> {
        self.errands().named(error)
    }

    /// Has the guest threads' runs at `runs` taken away, no more than [`RUNS_MOST`], and does not wait
    /// for it: [`Mapper::idle`] says when it is done. An empty mapping stays, which takes no memory,
    /// until the kernel maps something there.
    pub(crate) fn take_threads(&self, runs: impl Iterator<Item = u64>) -> Result<()> {
        let flags = Shows::Nothing.flags();
        for at in runs {
            let nothing = show(at, THREAD_PAGES * PAGE, protection(NO_ACCESS), flags, None);
            self.errands().later(libc::SYS_mmap, nothing)?;
        }
        self.errands().leave_quietly(self.own_from - BELL_BELOW);
        Ok(())
    }

    /// The thread's own number at the host.
    pub(crate) fn id(&self) -> Result<libc::pid_t> {
        let id = self.errands().call(libc::SYS_gettid, [0; 6])?;
        Ok(id as libc::pid_t)
    }

    /// The thread does what it was asked and is asked for nothing more ([`Errands::end`]).
    pub(crate) fn end(&self) {
        self.errands().end();
    }

    /// An errand comes in a moment ([`Errands::rouse`]).
    pub(crate) fn rouse(&self) {
        self.errands().rouse();
    }

    /// Whether everything asked of the thread is done, or the process is gone.
    pub(crate) fn idle(&self) -> bool {
        self.errands().idle()
    }

    /// As [`Mapper::idle`]. When it is not, the process's bell rings once it is.
    pub(crate) fn idle_or_rings(&self) -> bool {
        self.errands().idle_or_rings(self.own_from - BELL_BELOW)
    }

    /// Maps `len` bytes of `file` from `offset`, a device's memory, at `address`.
    pub(crate) fn map_device(
        &self,
        address: u64,
        len: u64,
        access: Access,
        file: &File,
        offset: u64,
    ) -> Result<()> {
        self.hand.take(file.as_raw_fd())?;
        let shown = Some((COMES, offset));
        let map = show(address, len, protection(access), libc::MAP_SHARED, shown);
        let mapped = self.errands().call(libc::SYS_mmap, map);
        // The mapping holds the file.
        self.hand.close(COMES)?;
        mapped.map(|_| ())
    }

    /// A new socket of the process's. Its only descriptor is this process's: a guest thread never has
    /// one, not for a moment.
    pub(crate) fn socket(&self, kind: Socket) -> Result<OwnedFd> {
        let family = if kind.ipv6 {
            libc::AF_INET6
        } else {
            libc::AF_INET
        };
        let (way, protocol) = match (kind.echoes, kind.datagrams, kind.ipv6) {
            (true, _, false) => (libc::SOCK_DGRAM, libc::IPPROTO_ICMP),
            (true, _, true) => (libc::SOCK_DGRAM, libc::IPPROTO_ICMPV6),
            (false, true, _) => (libc::SOCK_DGRAM, 0),
            (false, false, _) => (libc::SOCK_STREAM, 0),
        };
        let way = way | libc::SOCK_CLOEXEC;
        let asked = [family as u64, way as u64, protocol as u64, 0, 0, 0];
        let made = self.errands().call(libc::SYS_socket, asked)?;
        // What came over the socket before this one does.
        drop(self.offered());
        let hand = &self.hand;
        let sent = (hand.errands).give(hand.theirs, hand.pages_at, made as RawFd);
        hand.close(made)?;
        sent?;
        // SAFETY: the socket is this value's, and only read here, by who holds the address space.
        unsafe { receive(hand.socket.as_raw_fd(), 0, true) }
            .and_then(|(_, socket)| socket)
            .ok_or_else(|| ErrorKind::UnexpectedEof.into())
    }

    /// Has `number`, a read or a write of the pool at a place in it, copy the `len` bytes that are at
    /// `there` in the process and at byte `at` of the pool. A few pages go with the orders around them.
    fn copy(&self, number: libc::c_long, there: u64, len: u64, at: u64) -> Result<()> {
        let pool = self.own_from + POOL;
        let part = |done, len| [pool, there + done, len, at + done, 0, 0];
        if len <= COPY_ALONG {
            return (0..len / PAGE)
                .try_for_each(|page| self.errands().later(number, part(page * PAGE, PAGE)));
        }
        let mut done = 0;
        while done < len {
            match self
                .errands()
                .call(number, part(done, (len - done).min(COPY_MOST)))?
            {
                0 => return Err(ErrorKind::UnexpectedEof.into()),
                more => done += more,
            }
        }
        Ok(())
    }
}

/// The [`Mapper`] as the process's address space asks it.
pub(crate) struct Maps(pub(crate) Arc<Mapper>);

impl Calls for Maps {
    fn map(&mut self, address: u64, len: u64, access: Access, shows: Shows) -> Result<()> {
        let it = &self.0;
        let file = match shows {
            Shows::Nothing | Shows::Fresh => None,
            Shows::Pool(at) => Some((it.own_from + POOL, at)),
            Shows::Empty => Some((it.own_from + EMPTY, 0)),
            Shows::File { number, at } => {
                let file = locked(&it.files).get(&number).copied();
                within_file(file.ok_or_else(|| failed(libc::EBADF))?, at, len)?;
                Some((FILES + u64::from(number), at))
            }
        };
        let map = show(address, len, protection(access), shows.flags(), file);
        it.errands().later(libc::SYS_mmap, map)
    }

    fn protect(&mut self, address: u64, len: u64, access: Access) -> Result<()> {
        let how = protection(access) as u64;
        let errands = self.0.errands();
        errands.later(libc::SYS_mprotect, [address, len, how, 0, 0, 0])
    }

    fn move_pages(&mut self, from: u64, len: u64, to: u64) -> Result<()> {
        let errands = self.0.errands();
        let how = libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED | libc::MREMAP_DONTUNMAP;
        let moves = |from, len, to| [from, len, len, how as u64, to, 0];
        if len == PAGE {
            return errands.later(libc::SYS_mremap, moves(from, len, to));
        }
        // The answer says how the pages can move, and nothing else's error is to be taken for it.
        errands.done()?;
        move_whole_or_by_page(from, len, to, |from, len, to| {
            let moved = errands.call(libc::SYS_mremap, moves(from, len, to));
            moved.map(|_| ())
        })
    }

    fn empty(&mut self, address: u64, len: u64) -> Result<()> {
        let how = libc::MADV_DONTNEED as u64;
        let errands = self.0.errands();
        errands.later(libc::SYS_madvise, [address, len, how, 0, 0, 0])
    }

    fn save(&mut self, from: u64, len: u64, at: u64) -> Result<()> {
        self.0.copy(libc::SYS_pwrite64, from, len, at)
    }

    fn load(&mut self, at: u64, len: u64, to: u64) -> Result<()> {
        self.0.copy(libc::SYS_pread64, to, len, at)
    }

    fn zero(&mut self, at: u64, len: u64) -> Result<()> {
        // What was asked for before may still use the bytes.
        self.0.errands().done()?;
        self.0.pool.discard(at, len)
    }

    fn give_file(&mut self, number: u32, file: RawFd) -> Result<()> {
        let it = &self.0;
        let place = FILES + u64::from(number);
        // The bell is the last number below the process's own.
        if place >= it.own_from - BELL_BELOW {
            return Err(failed(libc::EMFILE));
        }
        it.hand.take(file)?;
        let put = [COMES, place, libc::O_CLOEXEC as u64, 0, 0, 0];
        it.errands().later(libc::SYS_dup3, put)?;
        it.hand.close(COMES)?;
        locked(&it.files).insert(number, file);
        Ok(())
    }

    fn take_file(&mut self, number: u32) -> Result<()> {
        locked(&self.0.files).remove(&number);
        self.0.hand.close(FILES + u64::from(number))
    }

    fn finish(&mut self) -> Result<()> {
        self.0.errands().done()
    }
}

/// The thread that holds the descriptors of the guest's threads, and makes those threads.
pub(crate) struct Leader {
    hand: Hand,
    own_from: u64,
    peer: Arc<Peer>,
    table: Mutex<Table>,
    /// The bell rang since somebody last looked what became of a thread that is being made.
    rang: AtomicBool,
}

/// How much of a thread's part of the channels' file is behind its channel: the page of its own code,
/// where it has one ([`CODE_AT`]).
const CODE: u64 = if CODE_AT.is_some() { PAGE } else { 0 };
const _: () = assert!(THREAD_SIGNAL_STACK == THREAD_CHANNEL + CHANNEL);

/// What is told of a guest thread that was being made: its id, or why there is none.
pub(crate) type Made = Box<dyn FnOnce(Result<u32>) + Send>;

/// What is in the descriptor table of the guest's threads.
#[derive(Default)]
struct Table {
    /// The descriptors that were passed, each with the rights its file is open for.
    passed: BTreeMap<u64, u8>,
    /// Which of the lent numbers have a descriptor: bit n is the nth.
    lent: u64,
    /// Who is told of the thread that is being made. Its answer is read before the next errand, so that
    /// it is taken for no other's.
    making: Option<Made>,
}

impl Leader {
    /// The descriptor table, held. What became of a thread that was being made is known then.
    fn table(&self) -> MutexGuard<'_, Table> {
        let mut table = locked(&self.table);
        self.settle(&mut table);
        table
    }

    fn settle(&self, table: &mut Table) {
        if let Some(made) = table.making.take() {
            let made_as = self.hand.errands.left().map(|id| id as u32);
            made(made_as.map_err(|error| self.named(error)));
        }
    }

    /// `error`, which says the call it is of too if that was one of the thread's ([`Errands::named`]).
    pub(crate) fn named(&self, error: Error) -> Error {
        match self.hand.errands.named(&error) {
            Some(call) => Error::new(error.kind(), format!("{error}, of {call}")),
            None => error,
        }
    }

    /// As [`Mapper::rouse`].
    pub(crate) fn rouse(&self) {
        self.hand.errands.rouse();
    }

    /// Waits for what became of a thread that is being made.
    pub(crate) fn made(&self) {
        drop(self.table());
    }

    /// The process's bell rang: maybe a thread was made, or could not be. It waits for nobody.
    pub(crate) fn rung(&self) {
        self.rang.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        self.look();
    }

    /// Looks what became of a thread that is being made, if the bell rang. Whoever has the table has
    /// done so already, but for [`Leader::start`], which looks once it let go of it.
    fn look(&self) {
        while self.rang.load(Ordering::SeqCst) {
            let mut table = match self.table.try_lock() {
                Ok(table) => table,
                Err(TryLockError::Poisoned(table)) => table.into_inner(),
                Err(TryLockError::WouldBlock) => return,
            };
            self.rang.store(false, Ordering::SeqCst);
            if table.making.is_some() && self.hand.errands.idle() {
                self.settle(&mut table);
            }
            drop(table);
            fence(Ordering::SeqCst);
        }
    }

    /// As [`Mapper::end`], and has a second process there that keeps the memory when this one is killed
    /// ([`Errands::part`]). It waits for nothing: the process's bell rings once [`Leader::parted`] knows.
    pub(crate) fn part(&self) {
        // Whoever has the table is not done with it yet.
        let _table = self.table();
        self.hand.errands.part(self.own_from - BELL_BELOW);
    }

    /// As [`Errands::parted`].
    pub(crate) fn parted(&self, waits: bool) -> Option<Result<libc::pid_t>> {
        self.hand.errands.parted(waits)
    }

    /// The first number that no guest's descriptor has: those lent begin there.
    fn guests_end(&self) -> u64 {
        self.own_from - LENT
    }

    /// Has the process have a descriptor of `file` as `place`, in place of what is there.
    fn put(&self, file: &File, place: u64) -> Result<()> {
        // The thread wakes while the file is sent, and again while what it said is looked at.
        self.rouse();
        let told = self.hand.take(file.as_raw_fd())?;
        self.rouse();
        // The guest's code may have written there since: what the number names is looked at.
        let mut number = [0; 4];
        self.peer.read(told, &mut number)?;
        let number = u32::from_ne_bytes(number);
        if u64::from(number) >= self.guests_end() || !self.has(number, file)? {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "a guest process says another number than the descriptor has that it was given",
            ));
        }
        let number = u64::from(number);
        if number == place {
            return Ok(());
        }
        let put = [number, place, libc::O_CLOEXEC as u64, 0, 0, 0];
        self.hand.errands.later(libc::SYS_dup3, put)?;
        self.hand.close(number)
    }

    /// Whether the process's descriptor `number` is of `file`, open as it is here.
    fn has(&self, number: u32, file: &File) -> Result<bool> {
        let theirs = self.fetch(u64::from(number))?;
        Ok(looks(&theirs)? == looks(file)?)
    }

    /// The process's descriptor `number`, as this process's.
    fn fetch(&self, number: u64) -> Result<File> {
        let got = self.peer.fetch(number as usize)?;
        // SAFETY: made just now, and this function's own.
        Ok(unsafe { File::from_raw_fd(got as RawFd) })
    }

    /// Passes `file` to the guest's threads as `number`, open for no more than `rights`.
    pub(crate) fn pass(&self, number: u64, file: &File, rights: u8) -> Result<()> {
        if number >= self.guests_end() {
            return Err(failed(libc::EMFILE));
        }
        let mut table = self.table();
        self.put(file, number)?;
        table.passed.insert(number, rights);
        Ok(())
    }

    /// Whether the guest's threads may have `rights` on the descriptor `number` from now on. One whose
    /// file is open for more is taken back first: their filter does not know the rights.
    pub(crate) fn keeps(&self, number: u64, rights: u8) -> Result<bool> {
        let mut table = self.table();
        let Some(&open) = table.passed.get(&number) else {
            return Ok(false);
        };
        if open & !rights == 0 {
            return Ok(true);
        }
        table.passed.remove(&number);
        self.take_back(number)?;
        Ok(false)
    }

    /// Takes back what was passed as `number`, if it is there still.
    pub(crate) fn close(&self, number: u64) -> Result<()> {
        let mut table = self.table();
        match table.passed.remove(&number) {
            Some(_) => self.take_back(number),
            None => Ok(()),
        }
    }

    /// Puts a descriptor that refuses every call where one of the guest's was. The number is never free
    /// again, so that a call of a thread that was on its way to it finds no other file there: the
    /// descriptors that come take the lowest free number first.
    fn take_back(&self, number: u64) -> Result<()> {
        let refuses = self.own_from + REFUSES;
        let put = [refuses, number, libc::O_CLOEXEC as u64, 0, 0, 0];
        self.hand.errands.call(libc::SYS_dup3, put).map(|_| ())
    }

    /// Lends the process `file` for a call that the kernel has one of its threads make, and returns
    /// the number it has there, until [`Leader::take_lent`].
    pub(crate) fn lend(&self, file: &File) -> Result<u64> {
        let mut table = self.table();
        let free = u64::from(table.lent.trailing_ones());
        // The bell has the last.
        if free >= LENT - BELL_BELOW {
            return Err(failed(libc::EMFILE));
        }
        let number = self.guests_end() + free;
        self.put(file, number)?;
        table.lent |= 1 << free;
        Ok(number)
    }

    /// Closes `number`: a descriptor that was lent, or one that the host's kernel made for a guest
    /// thread's call.
    pub(crate) fn take_lent(&self, number: u64) -> Result<()> {
        let mut table = self.table();
        if let Some(lent) = number.checked_sub(self.guests_end()) {
            if lent >= LENT - BELL_BELOW || table.lent & 1 << lent == 0 {
                return Ok(());
            }
            table.lent &= !(1 << lent);
        } else if table.passed.contains_key(&number) {
            return Ok(());
        }
        self.hand.close(number)
    }

    /// The descriptor `number` that a guest thread has, as this process's. It is the thread's word:
    /// none of the process's own is given for it.
    pub(crate) fn fetch_guests(&self, number: u64) -> Result<File> {
        if number >= self.guests_end() {
            return Err(failed(libc::EBADF));
        }
        self.fetch(number)
    }

    /// Closes everything the guest's threads were given.
    pub(crate) fn renew(&self) -> Result<()> {
        let mut table = self.table();
        *table = Table::default();
        let last = self.own_from - BELL_BELOW - 1;
        let every = [0, last, 0, 0, 0, 0];
        (self.hand.errands.call(libc::SYS_close_range, every)).map(|_| ())
    }

    /// Maps a guest thread's run of the host's pages at `at`, the page of its channel, which is at byte
    /// `channel` of the channels' file, and its stacks, and starts the thread there with its filters. It is
    /// one errand, which nobody waits for: the bell rings once it is done, and `made` is told what became
    /// of it then, or before the next errand or when somebody asks ([`Leader::made`]) if that is sooner.
    /// The thread takes its filter meanwhile, so who is told is there when it runs. An error here is that there
    /// is nobody to make it; `made` is not told then.
    pub(crate) fn start(&self, at: u64, channel: u64, made: Made) -> Result<()> {
        const BOTH: libc::c_int = libc::PROT_READ | libc::PROT_WRITE;
        const RUN: libc::c_int = libc::PROT_READ | libc::PROT_EXEC;
        let mut table = self.table();
        let map = |arguments| self.hand.errands.later(libc::SYS_mmap, arguments);
        let stacks = at + THREAD_SIGNAL_STACK;
        let memory = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
        map(show(
            stacks,
            SIGNAL_STACK + THREAD_STACK,
            BOTH,
            memory,
            None,
        ))?;
        let part = |at, len, protection, from| {
            let file = Some((self.own_from + CHANNELS, channel + from));
            show(at, len, protection, libc::MAP_SHARED, file)
        };
        // With the page of the thread's code to write, which is behind it here as in the file.
        map(part(at + THREAD_CHANNEL, CHANNEL + CODE, BOTH, 0))?;
        if let Some(code) = CODE_AT {
            map(part(stacks + code, PAGE, RUN, CHANNEL))?;
        }
        let flags = libc::CLONE_VM
            | libc::CLONE_FS
            | libc::CLONE_FILES
            | libc::CLONE_SIGHAND
            | libc::CLONE_THREAD
            | libc::CLONE_SYSVSEM;
        let stack = at + THREAD_PAGES * PAGE;
        let clone = [flags as u64, stack, 0, 0, 0, 0];
        self.hand.errands.later(libc::SYS_clone, clone)?;
        self.hand.errands.leave(self.own_from - BELL_BELOW);
        table.making = Some(made);
        drop(table);
        fence(Ordering::SeqCst);
        self.look();
        Ok(())
    }
}

/// A [`Leader`] whose process does not run yet.
pub(crate) struct LeaderToBe {
    hand: Hand,
    own_from: u64,
}

impl LeaderToBe {
    /// As [`Mapper::new`], with what the leader and each guest thread run under.
    pub(crate) fn new(
        own_from: u64,
        pages_at: u64,
        stack_at: u64,
        filters: &Filters,
    ) -> Result<(Self, Given)> {
        let control = stack_at + CONTROLS[0];
        let (hand, given) = Hand::new(own_from + LEADER_SOCKET, pages_at, control)?;
        (hand.errands).filters(&filters.maker, &[&filters.thread], pages_at)?;
        Ok((Self { hand, own_from }, given))
    }

    /// The leader of the process `peer`.
    pub(crate) fn of(self, peer: Arc<Peer>) -> Leader {
        Leader {
            hand: self.hand,
            own_from: self.own_from,
            peer,
            table: Mutex::default(),
            rang: AtomicBool::new(false),
        }
    }
}

/// What tells an open file from another: the file, and how it is open.
fn looks(file: &File) -> Result<[u64; 4]> {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut about: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the call writes at most the structure; the descriptor is open for as long as `file`.
    let (told, flags) = unsafe {
        (
            libc::fstat(file.as_raw_fd(), &mut about),
            libc::fcntl(file.as_raw_fd(), libc::F_GETFL),
        )
    };
    if told != 0 || flags < 0 {
        return Err(Error::last_os_error());
    }
    let how = flags & (libc::O_ACCMODE | libc::O_PATH);
    Ok([about.st_dev, about.st_ino, about.st_rdev, how as u64])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errands::{begin, hold_signals, map, turn_at, PAGES_LEN};
    use dsx_memory::calls::empty_file;
    use dsx_memory::{AddressSpace, Change, Room};
    use dsx_syscall::pass::{bpf, Instruction, VERDICT_ALLOW};
    use std::sync::atomic::AtomicU32;

    const POOL_LEN: u64 = 64 * PAGE;

    /// `len` bytes of this process for one test alone, which take no memory.
    fn room(len: u64) -> u64 {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
        // SAFETY: a new mapping anywhere the host chooses.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len as usize,
                libc::PROT_NONE,
                flags,
                -1,
                0,
            )
        };
        assert_ne!(at, libc::MAP_FAILED);
        at as u64
    }

    unsafe extern "C" fn none(_stack: u64) -> ! {
        std::process::abort()
    }

    /// An address space of this process that a mapper of this process changes, and where that has its
    /// pages.
    struct Mapped {
        pool: Arc<Pool>,
        mapper: Arc<Mapper>,
        space: AddressSpace,
        at: u64,
        pages_at: u64,
    }

    /// The mapper's descriptors are counted from `own_from`, which no other test's are. This process's
    /// memory is not changed from outside.
    fn mapped(own_from: u64) -> Mapped {
        mapped_with(own_from, false)
    }

    /// As [`mapped`], and `offers` says whether the memory is changed from outside where the host lets it.
    fn mapped_with(own_from: u64, offers: bool) -> Mapped {
        let pool = Arc::new(Pool::create(POOL_LEN).unwrap());
        pool.commit(0, POOL_LEN).unwrap();
        let pages_at = room(PAGES_LEN as u64);
        let (mapper, given) = Mapper::new(&pool, own_from, pages_at, room(STACK)).unwrap();
        if offers {
            offer(&given.socket).unwrap();
        }
        let empty = empty_file().unwrap();
        let theirs = [
            (pool.handle() as RawFd, own_from + POOL),
            (empty.as_raw_fd(), own_from + EMPTY),
            (given.socket.as_raw_fd(), own_from + MAPPER_SOCKET),
        ];
        // SAFETY: the room is that thread's alone, and stays. Its descriptor table is a copy of this
        // one's, which lets go of the numbers right after. This thread's signals are let in again.
        unsafe {
            for (file, number) in theirs {
                assert!(libc::fcntl(number as RawFd, libc::F_GETFD) < 0);
                assert!(libc::dup3(file, number as RawFd, libc::O_CLOEXEC) >= 0);
            }
            map(&given.errands.pages, pages_at, none).unwrap();
            let had = hold_signals();
            begin(pages_at, given.errands.answers.as_raw_fd()).unwrap();
            libc::pthread_sigmask(libc::SIG_SETMASK, &had, std::ptr::null_mut());
            for (_, number) in theirs {
                libc::close(number as RawFd);
            }
        }
        let mapper = Arc::new(mapper);
        let own = Room::new(room(Room::len_for(POOL_LEN)), POOL_LEN);
        let at = room(POOL_LEN);
        let it = mapper.clone();
        let calls = Looked::new(
            Box::new(Maps(mapper.clone())),
            at..at + POOL_LEN,
            Box::new(move || it.offered().take()),
        );
        let space = AddressSpace::new(Box::new(calls), own).unwrap();
        Mapped {
            pool,
            mapper,
            space,
            at,
            pages_at,
        }
    }

    impl Mapped {
        /// How often the mapper was woken for `changes`.
        fn wakes(&mut self, changes: &[Change]) -> u32 {
            // SAFETY: the page stays mapped for as long as the test runs.
            let turn = unsafe { &*(turn_at(self.pages_at) as *const AtomicU32) };
            let before = turn.load(Ordering::SeqCst);
            self.space.apply(changes).unwrap();
            turn.load(Ordering::SeqCst) - before
        }

        fn end(self) {
            ends(self.mapper.errands());
        }
    }

    /// How long a test waits for what happens at once, in milliseconds, before it fails.
    const IN_VAIN: libc::c_int = 30_000;

    /// Has the thread of `errands` end. Its pipe ends with it, unless another has the end that it writes:
    /// then whoever reads the pipe would wait for good.
    fn ends(errands: &Errands) {
        errands.later(libc::SYS_exit, [0; 6]).unwrap();
        errands.leave(0);
        assert!(
            errands.said(IN_VAIN),
            "the thread was told to end and its pipe has not: another has the end that it writes"
        );
        assert_eq!(errands.left().unwrap_err().kind(), ErrorKind::BrokenPipe);
    }

    /// Waits until `bell` rings, which says `what`.
    fn hear(bell: &OwnedFd, what: &str) {
        let mut waits = libc::pollfd {
            fd: bell.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one entry, which lives for the call.
        let rang = unsafe { libc::poll(&mut waits, 1, IN_VAIN) };
        assert_eq!(rang, 1, "the bell did not ring to say {what}");
        let mut count = 0u64;
        // SAFETY: eight bytes of this frame's, which an eventfd writes.
        let read = unsafe { libc::read(waits.fd, std::ptr::from_mut(&mut count).cast(), 8) };
        assert_eq!(read, 8);
    }

    fn fill(address: u64, pages: u64, byte: u8) {
        // SAFETY: the test mapped writable pages there.
        unsafe { (address as *mut u8).write_bytes(byte, (pages * PAGE) as usize) };
    }

    fn first_and_last(address: u64, pages: u64) -> [u8; 2] {
        // SAFETY: the test mapped readable pages there.
        [0, pages * PAGE - 1].map(|at| unsafe { ((address + at) as *const u8).read_volatile() })
    }

    /// While a thread of the guest waits, each time the mapper is woken costs as much as all it is told
    /// then.
    #[test]
    fn nfr1_pages_that_move_between_the_pool_and_their_process_wake_its_mapper_once() {
        let mut it = mapped(700);
        let own = |guest, pages, at| Change::MapOwn {
            guest,
            pages,
            at,
            own: at,
            access: Access::READ_WRITE,
        };
        // A page that the kernel made for the process goes from the pool to where it is mapped.
        it.pool.write(4 * PAGE, &[7; PAGE as usize]).unwrap();
        let home = Change::Home {
            guest: 0,
            pages: 1,
            at: 4 * PAGE,
            own: 4 * PAGE,
        };
        let at = it.at;
        assert_eq!(it.wakes(&[home, own(at, 1, 4 * PAGE)]), 1);
        assert_eq!(first_and_last(at, 1), [7, 7]);
        // It is the process's: what the pool has there since is not seen.
        it.pool.write(4 * PAGE, &[1; PAGE as usize]).unwrap();
        assert_eq!(first_and_last(at, 1), [7, 7]);

        // And pages of the process's go to the pool, mapped or not.
        let more = at + 8 * PAGE;
        assert_eq!(it.wakes(&[own(more, 3, 8 * PAGE)]), 1);
        fill(more, 3, 9);
        let bring = Change::Bring {
            guest: more,
            pages: 3,
            at: 8 * PAGE,
            own: 8 * PAGE,
        };
        assert_eq!(it.wakes(&[bring]), 1);
        let mut pooled = vec![0; 3 * PAGE as usize];
        it.pool.read(8 * PAGE, &mut pooled).unwrap();
        assert_eq!(pooled, vec![9; 3 * PAGE as usize]);
        assert_eq!(first_and_last(more, 3), [9, 9]);
        it.end();
    }

    /// Where the host lets the process's memory be changed from outside, its mapper is left asleep for
    /// what comes most often. Where it does not, all of it is done as before.
    #[test]
    fn nfr1_a_first_write_and_the_right_to_write_wake_no_mapper() {
        let lets = dsx_memory::outside::offer().map(|it| it.protects());
        println!("changed from outside, and the right to write: {lets:?}");
        let mut it = mapped_with(740, true);
        let own = |guest, at, access| Change::MapOwn {
            guest,
            pages: 1,
            at,
            own: at,
            access,
        };
        let at = it.at;
        it.wakes(&[own(at, 0, Access::READ_WRITE)]);
        fill(at, 1, 6);
        let next = it.wakes(&[own(at + PAGE, PAGE, Access::READ_WRITE)]);
        fill(at + PAGE, 1, 7);
        let read = it.wakes(&[own(at, 0, Access::READ)]);
        assert_eq!(first_and_last(at, 1), [6, 6]);
        let write = it.wakes(&[own(at, 0, Access::READ_WRITE)]);
        fill(at, 1, 8);
        assert_eq!(first_and_last(at, 2), [8, 7]);
        let outside = u32::from(lets.is_err());
        let rights = u32::from(!matches!(lets, Ok(true)));
        assert_eq!([next, read, write], [outside, rights, rights]);
        // A socket comes over the way the memory was offered, whichever is first.
        let kind = Socket {
            ipv6: false,
            datagrams: true,
            echoes: false,
        };
        assert!(it.mapper.socket(kind).is_ok());
        it.end();
    }

    /// The addresses around a fresh page are looked after with it, but for those that the host gives no
    /// process: the first page a program may have is no other than the rest.
    #[test]
    fn nfr5_a_fresh_page_comes_at_the_lowest_address_the_host_gives() {
        let it = mapped_with(900, true);
        let at = crate::guest::lowest();
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let first = maps.split('-').next().unwrap();
        let first = u64::from_str_radix(first, 16).unwrap();
        assert!(
            first >= 64 << 20,
            "this test's own program is at {first:#x}"
        );
        let own = Room::new(room(Room::len_for(POOL_LEN)), POOL_LEN);
        let mut space = AddressSpace::new(it.mapper.calls(), own).unwrap();
        space
            .apply([Change::MapOwn {
                guest: at,
                pages: 1,
                at: 0,
                own: 0,
                access: Access::READ_WRITE,
            }])
            .unwrap();
        fill(at, 1, 6);
        assert_eq!(first_and_last(at, 1), [6, 6]);
        it.end();
    }

    /// Nobody waits for a guest thread to be made. When it cannot be, the bell rings and that is told,
    /// and no other errand's answer is taken for it.
    #[test]
    fn nfr5_a_guest_thread_that_cannot_be_made_is_told_of_and_waited_for_by_nobody() {
        let own_from = 860;
        let pages_at = room(PAGES_LEN as u64);
        let filters = Filters {
            maker: Vec::new(),
            thread: Vec::new(),
        };
        let (leader, given) = LeaderToBe::new(own_from, pages_at, room(STACK), &filters).unwrap();
        // SAFETY: plain values; the descriptors are this test's. The room is that thread's alone, and
        // stays. Its table is a copy of this one's, and it has no file of channels.
        let bell = unsafe {
            let bell = libc::eventfd(0, libc::EFD_CLOEXEC);
            let number = (own_from - BELL_BELOW) as RawFd;
            assert!(libc::fcntl(number, libc::F_GETFD) < 0);
            assert!(libc::dup3(bell, number, libc::O_CLOEXEC) >= 0);
            map(&given.errands.pages, pages_at, none).unwrap();
            let had = hold_signals();
            begin(pages_at, given.errands.answers.as_raw_fd()).unwrap();
            libc::pthread_sigmask(libc::SIG_SETMASK, &had, std::ptr::null_mut());
            libc::close(number);
            OwnedFd::from_raw_fd(bell)
        };
        // The pipe ends with the thread: nobody else has the end that it writes.
        drop(given);
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let leader = leader.of(Arc::new(Peer::of(&child).unwrap()));
        let at = room(THREAD_PAGES * PAGE);
        let fails = |looks: &dyn Fn()| {
            let (tell, told) = std::sync::mpsc::channel();
            let made: Made = Box::new(move |made| tell.send(made).unwrap());
            leader.start(at, 0, made).unwrap();
            looks();
            let made = told.try_recv().expect("it is told of by then");
            // The page of the channel, which is the second it maps.
            let why = made.unwrap_err().to_string();
            let page = format!(
                "mmap({:#x}, {:#x}, 0x3, ",
                at + THREAD_CHANNEL,
                CHANNEL + CODE
            );
            assert!(why.contains(&page), "{why}");
        };
        fails(&|| {
            hear(&bell, "that a thread could not be made");
            leader.rung();
        });
        // Whoever has another errand is told of its own.
        fails(&|| leader.close(3).unwrap());
        fails(&|| leader.made());
        ends(&leader.hand.errands);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// The bell rings as soon as a guest thread is there, and does not wait for what it says.
    #[test]
    fn nfr3_the_bell_rings_once_a_guest_thread_is_made() {
        /// The thread's code: it ends at once.
        unsafe extern "C" fn over(_stack: u64) -> ! {
            loop {
                // SAFETY: plain values; only this thread ends.
                unsafe { libc::syscall(libc::SYS_exit, 0) };
            }
        }
        let own_from = 960;
        let pages_at = room(PAGES_LEN as u64);
        // A new thread runs nothing without a filter of its own: this one lets every call run.
        let runs = Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW);
        let filters = Filters {
            maker: Vec::new(),
            thread: vec![runs],
        };
        let (leader, given) = LeaderToBe::new(own_from, pages_at, room(STACK), &filters).unwrap();
        let channels = empty_file().unwrap();
        // SAFETY: as in the test of a thread that cannot be made.
        let bell = unsafe {
            let bell = OwnedFd::from_raw_fd(libc::eventfd(0, libc::EFD_CLOEXEC));
            let theirs = [
                (bell.as_raw_fd(), (own_from - BELL_BELOW) as RawFd),
                (channels.as_raw_fd(), (own_from + CHANNELS) as RawFd),
            ];
            for (file, number) in theirs {
                assert!(libc::fcntl(number, libc::F_GETFD) < 0);
                assert!(libc::dup3(file, number, libc::O_CLOEXEC) >= 0);
            }
            map(&given.errands.pages, pages_at, over).unwrap();
            // The new threads have this from the thread that calls here, as a guest process's have it
            // from its first one: a thread may take a filter then.
            assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
            let had = hold_signals();
            begin(pages_at, given.errands.answers.as_raw_fd()).unwrap();
            libc::pthread_sigmask(libc::SIG_SETMASK, &had, std::ptr::null_mut());
            for (_, number) in theirs {
                libc::close(number);
            }
            bell
        };
        // The pipe ends with the thread: nobody else has the end that it writes.
        drop(given);
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let leader = leader.of(Arc::new(Peer::of(&child).unwrap()));
        let (tell, told) = std::sync::mpsc::channel();
        let made: Made = Box::new(move |made| tell.send(made).unwrap());
        leader.start(room(THREAD_PAGES * PAGE), 0, made).unwrap();
        hear(&bell, "that the thread is there");
        leader.rung();
        assert!(told.try_recv().expect("it is told of by then").unwrap() > 0);
        ends(&leader.hand.errands);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Many pages are copied by few calls, whose result is looked at.
    #[test]
    fn nfr1_many_pages_that_move_are_copied_whole() {
        let mut it = mapped(720);
        let pages = COPY_ALONG / PAGE + 8;
        let at = it.at;
        let own = Change::MapOwn {
            guest: at,
            pages,
            at: 0,
            own: 0,
            access: Access::READ_WRITE,
        };
        it.wakes(&[own]);
        fill(at, pages, 5);
        let bring = Change::Bring {
            guest: at,
            pages,
            at: 0,
            own: 0,
        };
        it.wakes(&[bring]);
        let mut pooled = vec![0; (pages * PAGE) as usize];
        it.pool.read(0, &mut pooled).unwrap();
        assert!(pooled.iter().all(|&byte| byte == 5));
        let home = Change::Home {
            guest: at,
            pages,
            at: 0,
            own: 0,
        };
        it.wakes(&[home]);
        it.pool
            .write(0, &pooled.iter().map(|_| 1).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(first_and_last(at, pages), [5, 5]);
        it.end();
    }
}

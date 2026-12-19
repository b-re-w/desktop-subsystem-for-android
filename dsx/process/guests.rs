//! The guest's processes, as the host of the guest's kernel runs them.
//!
//! The kernel keeps every process's page tables and decides everything about it. This is what
//! answers the kernel's calls ([`Spaces`]) with host processes: an address space of the
//! kernel is one guest process ([`Guest`]), a page the kernel maps is a change in that
//! process's queue, and a thread the kernel runs is a thread of that process, run until its
//! code needs the kernel.
//!
//! Each of the kernel's processors is a host thread, and they call at the same time. What one
//! process is asked, only the callers that want something of that process wait for.
//!
//! A page that the kernel hands a process as zeros goes into that process's own memory, where
//! the host counts it as the process's. It comes into the kernel's memory, once and for good,
//! when the kernel reads or writes it or maps it for another process too.

use crate::kernel::Guest;
use dsx_kernel::owners::{Owner, Owners};
use dsx_kernel::spaces::{self, Left, Registers, Spaces};
use dsx_memory::{Access, Change, Changes, Pool, PAGE, VIEW};
use dsx_syscall::channel::Socket;
use dsx_syscall::x86_64::{self, FRAME as GUEST_FRAME};
use dsx_syscall::{Channel, Frame, Reply, Request};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::os::windows::io::IntoRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Where each register of a guest thread's frame ([`x86_64::FRAME`]) is among the kernel's.
const IN_KERNEL: [usize; GUEST_FRAME.len()] = [
    spaces::AX,
    spaces::CX,
    spaces::DX,
    spaces::BX,
    spaces::SP,
    spaces::BP,
    spaces::SI,
    spaces::DI,
    spaces::R8,
    spaces::R9,
    spaces::R10,
    spaces::R11,
    spaces::R12,
    spaces::R13,
    spaces::R14,
    spaces::R15,
    spaces::IP,
    spaces::FLAGS,
    spaces::FS_BASE,
    spaces::GS_BASE,
];

fn to_frame(registers: &Registers) -> Box<Frame> {
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    for (word, &place) in frame.iter_mut().zip(&IN_KERNEL) {
        *word = registers[place];
    }
    Box::new(frame)
}

fn from_frame(frame: &Frame, registers: &mut Registers) {
    for (&word, &place) in frame.iter().zip(&IN_KERNEL) {
        registers[place] = word;
    }
}

/// The runs of pages as a space is to have them ([`Guests::placed`]), and those of them that
/// were new to the kernel.
type Placed = (Vec<(u64, u64, bool)>, Vec<u64>);

/// What a thread that waits for the kernel's answer is owed.
enum Owed {
    /// Its registers: it has none yet, or left for something that is not a call.
    Nothing,
    /// The result of the system call it left for.
    Result,
    /// An answer the kernel gave and the thread has not had, because an interrupt waited
    /// when it was to run: exactly this frame, or this result of its call.
    Frame(Box<Frame>),
    Returned(u64),
}

struct Space {
    memory: Arc<Pool>,
    queue_at: u64,
    queue_pages: u64,
    /// The process's queue of changes, once the process exists.
    queue: Option<Changes>,
    /// The changes that found the queue full or the process not there yet, oldest first.
    /// They go into the queue, in order, before a thread of the process runs. A page of a file
    /// is here as the page of the kernel's that it is ([`Space::for_process`]).
    late: VecDeque<Change>,
    guest: Option<Arc<Guest>>,
    /// The files whose pages the process may have: the handle here, and the process's own.
    files: BTreeMap<u32, u32>,
    /// How many changes the queue had when the last one that gives back pages of the process's
    /// own went into it ([`Space::own_reachable`]).
    last_drop: Option<u64>,
    /// While the space has no process yet: the pages of its own that the kernel put in its
    /// memory for it, each where the space has it and where the kernel does. They go into the
    /// process's memory when it starts ([`Guests::adopt`]).
    early: Vec<(u64, u64)>,
    /// While the space has no process yet: pages the kernel copied for it alone, to be mapped
    /// there, which are its own as the pages of `early` are.
    copied: BTreeSet<u64>,
}

struct Thread {
    guest: Arc<Guest>,
    channel: Arc<Channel>,
    place: u32,
    owed: Owed,
}

/// The spaces and the threads there are. It is never locked while a process is waited for, and
/// nothing else is locked under it.
#[derive(Default)]
struct Held {
    spaces: BTreeMap<u64, Arc<Mutex<Space>>>,
    /// Each with the space it is of.
    threads: BTreeMap<u64, (u64, Arc<Mutex<Thread>>)>,
    made: u64,
}

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// How the kernel's memory is held, in bytes of the pieces that are committed. With the private
/// memory of each guest process (its own pages) this is all the memory the guest uses, each
/// page counted once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KernelMemory {
    /// Pieces no guest process was given: the kernel's own data, mapped by its process alone.
    pub alone: u64,
    /// Pieces one or more guest processes were given: pages they share, and the queues.
    pub shared: u64,
    /// Pieces that hold pages of one guest process alone, which no other was given
    /// ([`Spaces::own_piece`]): that process's own memory, as its private memory is.
    pub own: u64,
}

/// The guest's processes on this host. One of these answers one kernel.
///
/// A thread is locked before its space. Each is locked for as long as something is asked of its
/// process, so others go on meanwhile.
pub struct Guests {
    /// The kernel's memory.
    memory: OnceLock<Arc<Pool>>,
    /// The program that is the host process of a guest process.
    program: PathBuf,
    held: Mutex<Held>,
    /// The thread whose code runs on each of the kernel's processors now, for an interrupt
    /// of that processor to take out of it.
    running: Mutex<BTreeMap<usize, (Arc<Guest>, u32)>>,
    /// Where the bytes of each of the kernel's pages are.
    owners: OnceLock<Owners>,
    /// Held while a page goes to a process or comes back. Taken before a space.
    moving: Mutex<()>,
    /// The pieces that hold pages of one space alone, each with that space
    /// ([`Spaces::own_piece`]). Nothing else is locked under it.
    own_pieces: Mutex<BTreeMap<u64, u64>>,
}

impl Guests {
    /// Guest processes that are each a run of `program`.
    pub fn new(program: PathBuf) -> Self {
        Self {
            memory: OnceLock::new(),
            program,
            held: Mutex::default(),
            running: Mutex::default(),
            owners: OnceLock::new(),
            moving: Mutex::default(),
            own_pieces: Mutex::default(),
        }
    }

    /// How the kernel's memory is held now: what is its own, what guest processes share, and
    /// what is one guest process's own.
    pub fn memory(&self) -> KernelMemory {
        let Some(memory) = self.memory.get() else {
            return KernelMemory::default();
        };
        let spaces: Vec<(u64, Arc<Mutex<Space>>)> = (self.held().spaces.iter())
            .map(|(&number, space)| (number, space.clone()))
            .collect();
        // The spaces whose processes were given each piece.
        let mut given: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (number, space) in &spaces {
            let Some(guest) = locked(space).guest.clone() else {
                continue;
            };
            for at in guest.given() {
                given.entry(at).or_default().push(*number);
            }
        }
        let own = locked(&self.own_pieces).clone();
        let mut held = KernelMemory::default();
        for at in memory.pieces() {
            let len = VIEW.min(memory.len() - at);
            match given.get(&at) {
                None => held.alone += len,
                Some(spaces) if own.get(&at).is_some_and(|whose| spaces[..] == [*whose]) => {
                    held.own += len
                }
                Some(_) => held.shared += len,
            }
        }
        held
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        locked(&self.held)
    }

    fn space(&self, space: u64) -> Option<Arc<Mutex<Space>>> {
        self.held().spaces.get(&space).cloned()
    }

    /// The thread, and the space it is of.
    fn thread(&self, thread: u64) -> Option<(u64, Arc<Mutex<Thread>>)> {
        self.held().threads.get(&thread).cloned()
    }

    fn running(&self) -> MutexGuard<'_, BTreeMap<usize, (Arc<Guest>, u32)>> {
        locked(&self.running)
    }

    fn moving(&self) -> MutexGuard<'_, ()> {
        locked(&self.moving)
    }

    /// Has the process of `space` apply every change queued for it. `false` when it is gone.
    fn applied(&self, space: u64) -> bool {
        let Some(space) = self.space(space) else {
            return false;
        };
        loop {
            let (guest, queued) = {
                let mut space = locked(&space);
                let Some(guest) = space.guest.clone() else {
                    return false;
                };
                (guest, space.queue_late())
            };
            if !guest.settle() {
                return false;
            }
            if queued {
                return true;
            }
        }
    }

    /// As [`Guests::applied`], by `thread`, which waits in the kernel. `false` when the thread is
    /// not the space's, or is gone.
    fn applied_by(&self, thread: u64, space: u64) -> bool {
        let Some((_, known)) = self.thread(thread).filter(|&(whose, _)| whose == space) else {
            return false;
        };
        let known = locked(&known);
        let caught_up =
            (self.space(space)).is_some_and(|space| locked(&space).catch_up(&known.channel));
        if !caught_up {
            return false;
        }
        known.channel.reply(Reply::Apply);
        known.channel.next() == Some(Request::Applied)
    }

    /// The pages from `at` for `pages` pages as `space` is to have them at `guest`: each run
    /// with where it begins, how many pages it has, and whether they are the process's own. The
    /// caller holds `moving`.
    fn placed(&self, space: u64, guest: u64, pages: u64, at: u64) -> Placed {
        let Some(owners) = self.owners.get() else {
            return (vec![(at, pages, false)], Vec::new());
        };
        // A space with no process yet has nowhere to put a page: what the kernel writes for a
        // program before it runs stays in the kernel's memory.
        let has_process = (self.space(space)).is_some_and(|it| locked(&it).guest.is_some());
        let here: Vec<u64> = (0..pages)
            .map(|page| at + page * PAGE)
            .filter(|&at| match owners.of(at) {
                Owner::Kernel => false,
                Owner::New => !has_process,
                Owner::Space { space: whose, .. } => whose != space,
            })
            .collect();
        let fresh: Vec<u64> = (here.iter().copied())
            .filter(|&at| owners.of(at) == Owner::New)
            .collect();
        self.bring_pages(owners, &here, None);
        let mut runs: Vec<(u64, u64, bool)> = Vec::new();
        for page in 0..pages {
            let at = at + page * PAGE;
            let owner = owners.of(at);
            if owner == Owner::New {
                self.shut(at, 1, true);
            }
            let own = owner != Owner::Kernel;
            if own {
                let guest = guest + page * PAGE;
                owners.set(at, Owner::Space { space, guest });
            }
            match runs.last_mut() {
                Some((_, pages, last)) if *last == own => *pages += 1,
                _ => runs.push((at, 1, own)),
            }
        }
        (runs, fresh)
    }

    /// Moves the pages of its own that the kernel put in its memory for `space` before its
    /// process started into that process's memory, and has the queued changes map them from
    /// there. The caller holds `moving` and the space, whose process is there now.
    fn adopt(&self, space: u64, its: &mut Space) {
        let early = std::mem::take(&mut its.early);
        its.copied.clear();
        let (Some(owners), Some(memory), Some(guest)) =
            (self.owners.get(), self.memory.get(), its.guest.clone())
        else {
            return;
        };
        let mut moved: BTreeMap<u64, u64> = BTreeMap::new();
        for (place, at) in early {
            if owners.of(at) != Owner::Kernel {
                continue;
            }
            let mut page = vec![0u8; PAGE as usize];
            if memory.read(at, &mut page).is_err() || guest.own_write(at, &page).is_err() {
                continue;
            }
            owners.set(
                at,
                Owner::Space {
                    space,
                    guest: place,
                },
            );
            moved.insert(at, place);
        }
        if moved.is_empty() {
            return;
        }
        let late = std::mem::take(&mut its.late);
        for change in late {
            let Change::Map {
                guest: place,
                pages,
                at,
                access,
            } = change
            else {
                its.late.push_back(change);
                continue;
            };
            let mut first = 0;
            while first < pages {
                let own =
                    |page: u64| moved.get(&(at + page * PAGE)) == Some(&(place + page * PAGE));
                let kind = own(first);
                let mut end = first + 1;
                while end < pages && own(end) == kind {
                    end += 1;
                }
                let (guest, pages, at) = (place + first * PAGE, end - first, at + first * PAGE);
                its.late.push_back(match kind {
                    true => Change::MapOwn {
                        guest,
                        pages,
                        at,
                        access,
                    },
                    false => Change::Map {
                        guest,
                        pages,
                        at,
                        access,
                    },
                });
                first = end;
            }
        }
        for &at in moved.keys() {
            // The bytes are in the process now; the kernel has them brought when it touches them.
            let _ = memory.discard(at, PAGE);
            self.shut(at, 1, true);
        }
    }

    /// Has the bytes of the pages at `pages` be in the kernel's memory. The caller holds
    /// `moving`. `thread` waits in the kernel, if any, and is asked first.
    fn bring_pages(&self, owners: &Owners, pages: &[u64], thread: Option<u64>) {
        let mut coming: Vec<(u64, u64)> = Vec::new();
        // Pages that lie together for both sides, with the space that has them: they come in one
        // change, which costs little more than one page does.
        let mut runs: Vec<(u64, u64, u64, u64)> = Vec::new();
        for &at in pages {
            match owners.of(at) {
                Owner::Kernel => {}
                Owner::New => {
                    self.zero(at);
                    owners.set(at, Owner::Kernel);
                }
                Owner::Space { space, guest } => {
                    self.ready(at, PAGE);
                    self.shut(at, 1, false);
                    match runs.last_mut() {
                        Some((whose, from, pages, first))
                            if *whose == space
                                && *from + *pages * PAGE == guest
                                && *first + *pages * PAGE == at =>
                        {
                            *pages += 1;
                        }
                        _ => runs.push((space, guest, 1, at)),
                    }
                    coming.push((at, space));
                }
            }
        }
        for (space, guest, pages, at) in runs {
            if let Some(space) = self.space(space) {
                locked(&space).change(Change::Bring { guest, pages, at });
            }
        }
        let asked: BTreeSet<u64> = coming.iter().map(|&(_, space)| space).collect();
        let gone: BTreeSet<u64> = (asked.into_iter())
            .filter(|&space| {
                !thread.is_some_and(|thread| self.applied_by(thread, space)) && !self.applied(space)
            })
            .collect();
        for (at, space) in coming {
            // What was in the memory of a process that ended by itself went with it.
            if gone.contains(&space) {
                self.zero(at);
            }
            owners.set(at, Owner::Kernel);
        }
    }

    /// Has the process of `thread`, which waits in the kernel, have the pieces of the kernel's
    /// memory that hold the `len` bytes from `at`, for it to read or write them itself. `false`
    /// when the thread or its process is gone.
    fn reach(&self, thread: u64, at: u64, len: u64) -> bool {
        let Some((space, _)) = self.thread(thread) else {
            return false;
        };
        let Some(memory) = self.memory.get() else {
            return false;
        };
        let end = at.saturating_add(len).min(memory.len());
        if let Some(its) = self.space(space) {
            let mut its = locked(&its);
            let mut piece = at - at % VIEW;
            // The process is given a piece as a page of it is mapped there; the pages are not
            // mapped, so a change that maps none brings each piece.
            while piece < end {
                its.wants(piece);
                piece += VIEW;
            }
        }
        self.applied_by(thread, space)
    }

    /// The process of `space`, when the kernel's process may read and write its own pages in its
    /// memory ([`Space::own_reachable`]). The caller holds `moving`.
    fn reachable(&self, space: u64) -> Option<Arc<Guest>> {
        let space = self.space(space)?;
        let space = locked(&space);
        space.own_reachable().then(|| space.guest.clone()).flatten()
    }

    /// Puts a copy of the page at `from` into the page at `to` of the kernel's memory, in the
    /// memory of the process of `space`, where `to` is that process's own from then on. A space
    /// with no process yet keeps `to` in mind as its own, and the kernel makes the copy in its
    /// memory. `false` when the host did not make it. The caller holds `moving`.
    fn copy_into(&self, to: u64, from: u64, space: u64) -> bool {
        let (Some(owners), Some(memory)) = (self.owners.get(), self.memory.get()) else {
            return false;
        };
        // A page of a host file is read where the file is shown, which the kernel does.
        if to % PAGE != 0 || from % PAGE != 0 || to >= memory.len() || from >= memory.len() {
            return false;
        }
        if owners.of(to) != Owner::Kernel {
            return false;
        }
        let Some(its) = self.space(space) else {
            return false;
        };
        {
            let mut its = locked(&its);
            if its.guest.is_none() {
                its.copied.insert(to);
                return false;
            }
        }
        let Some(guest) = self.reachable(space) else {
            return false;
        };

        let mut page = vec![0u8; PAGE as usize];
        let read = match owners.of(from) {
            Owner::New => true,
            Owner::Kernel => {
                self.ready(from, PAGE);
                // SAFETY: the page is the kernel's, committed, and held by the kernel for the
                // copy; whoever else writes it races as the kernel's own copy would.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        memory.address(from),
                        page.as_mut_ptr(),
                        page.len(),
                    )
                };
                true
            }
            Owner::Space { space: whose, .. } => self
                .reachable(whose)
                .is_some_and(|its| its.own_read(from, &mut page).is_ok()),
        };
        if !read || guest.own_write(to, &page).is_err() {
            return false;
        }
        // Where the process has it is said when the kernel maps it ([`Guests::placed`]).
        owners.set(to, Owner::Space { space, guest: 0 });
        self.shut(to, 1, true);
        true
    }

    /// Writes zeros to the page at `at` in the kernel's memory.
    fn zero(&self, at: u64) {
        self.ready(at, PAGE);
        if let Some(memory) = self.memory.get() {
            // SAFETY: the page is one of the kernel's, was just committed, and nobody has its
            // bytes yet.
            unsafe { memory.address(at).write_bytes(0, PAGE as usize) };
        }
    }

    /// Has the `len` bytes from `at` be there for a process, whose touch of them nobody answers.
    fn ready(&self, at: u64, len: u64) {
        if let Some(memory) = self.memory.get().filter(|it| at < it.len()) {
            // A host that has no more to give refuses the process's touch, which ends it.
            let _ = memory.commit(at, len.min(memory.len() - at));
        }
    }

    /// In a debug build, has the kernel fault when it touches pages whose bytes are in a
    /// process and that it did not have brought.
    fn shut(&self, at: u64, pages: u64, shut: bool) {
        if !cfg!(debug_assertions) {
            return;
        }
        if let Some(memory) = self.memory.get() {
            memory
                .shut(at, pages * PAGE, shut)
                .expect("the host changes the access of a page of the kernel's memory");
        }
    }
}

impl Space {
    /// Queues a change behind every change before it.
    fn change(&mut self, change: Change) {
        // A page of its own that is replaced or taken away before the process starts may be
        // freed and be another's.
        if self.guest.is_none() && !self.early.is_empty() {
            if let Change::Map { guest, pages, .. }
            | Change::MapOwn { guest, pages, .. }
            | Change::Unmap { guest, pages } = change
            {
                let end = guest + pages * PAGE;
                self.early.retain(|&(at, _)| at < guest || at >= end);
            }
        }
        // Much is freed page by page, and one call to the host frees what lies together.
        if let (
            Some(Change::Drop { pages, at }),
            Change::Drop {
                pages: more,
                at: next,
            },
        ) = (self.late.back_mut(), change)
        {
            if *at + *pages * PAGE == next {
                *pages += more;
                return;
            }
        }
        if !self.late.is_empty() || !self.queue(change) {
            self.late.push_back(change);
        }
    }

    /// Puts a change into the queue. `false` when that has no room or is not there yet.
    fn queue(&mut self, change: Change) -> bool {
        if self.queue.is_none() {
            return false;
        }
        // A page that shows nothing any more was taken away by a change behind this one.
        let Some(change) = self.for_process(change) else {
            return true;
        };
        if !self.give_for(change) {
            return false;
        }
        // A piece asked for alone went in with what `give_for` queued.
        if matches!(change, Change::Give { .. }) {
            return true;
        }
        let Some(queue) = &self.queue else {
            return false;
        };
        if !queue.push(change) {
            return false;
        }
        if matches!(change, Change::Drop { .. }) {
            self.last_drop = Some(queue.written());
        }
        true
    }

    /// Whether the kernel's process may read and write the process's own pages in its memory:
    /// the process has applied every change that gives back pages of its own. Before that, a
    /// page there may be one whose memory goes back when the change is applied, with what was
    /// written to it since. A thread of the process applies them before its code runs on, so
    /// this is soon the case again.
    fn own_reachable(&self) -> bool {
        if (self.late.iter()).any(|change| matches!(change, Change::Drop { .. })) {
            return false;
        }
        match (self.last_drop, &self.queue) {
            (None, _) => true,
            // Counters that wrap: what is applied is at or past the last drop.
            (Some(last), Some(queue)) => queue.applied().wrapping_sub(last) < 1 << 63,
            (Some(_), None) => false,
        }
    }

    /// The change as the process takes it. To the kernel a page of a file is one of its own, in
    /// the room behind its memory. The process has no such room: it attaches the page from the
    /// file itself, of which it is given a handle when it gets the first page.
    fn for_process(&mut self, change: Change) -> Option<Change> {
        let Change::Map {
            guest,
            pages,
            at,
            access,
        } = change
        else {
            return Some(change);
        };
        // The kernel's image file's pages are of a file too ([`Pool::show_code`]).
        if at < self.memory.len() && self.memory.file_at(at).is_none() {
            return Some(change);
        }
        let (file, at) = self.memory.file_at(at)?;
        let file = match self.files.entry(file) {
            Entry::Occupied(given) => *given.get(),
            // It fails for a process that has ended, which needs no page.
            Entry::Vacant(place) => *place.insert(self.guest.as_ref()?.give_file(file).ok()?),
        };
        Some(Change::MapFile {
            guest,
            pages,
            file,
            at,
            access,
        })
    }

    /// Has the process be given the piece at `piece` of the kernel's memory, behind every change
    /// before.
    fn wants(&mut self, piece: u64) {
        let has = (self.guest.as_ref()).is_some_and(|guest| {
            (self.memory.piece(piece)).is_some_and(|(_, made)| guest.has_piece(piece, made))
        });
        if !has {
            self.change(Change::Give {
                at: piece,
                handle: 0,
            });
        }
    }

    /// Queues the pieces of the kernel's memory that the process needs for `change` and does
    /// not have: it maps only the pieces that hold pages it reaches. `false` when the queue has
    /// no room for them and the change.
    fn give_for(&mut self, change: Change) -> bool {
        let (at, pages) = match change {
            Change::Map { at, pages, .. }
            | Change::Bring { at, pages, .. }
            | Change::Home { at, pages, .. } => (at, pages),
            // One the kernel's side asked for ([`Space::wants`]): the piece itself comes here.
            Change::Give { at, .. } => (at, 1),
            _ => return true,
        };
        let (Some(guest), Some(queue)) = (self.guest.clone(), &self.queue) else {
            return false;
        };
        let end = (at + pages * PAGE).min(self.memory.len());
        let mut wanted = Vec::new();
        let mut piece = at - at % VIEW;
        while piece < end {
            if self.memory.piece(piece).is_none() {
                // The kernel committed the pages before it named them; a piece that went since
                // is made again, as the kernel's own touch would.
                let _ = (self.memory).commit(piece, VIEW.min(self.memory.len() - piece));
            }
            match self.memory.piece(piece) {
                Some((handle, made)) if !guest.has_piece(piece, made) => {
                    wanted.push((piece, handle, made))
                }
                _ => {}
            }
            piece += VIEW;
        }
        if wanted.is_empty() {
            return true;
        }
        // A piece and a stale one it replaces take two places each, and the change one more.
        if queue.room() < wanted.len() as u64 * 2 + 1 {
            return false;
        }
        for (piece, handle, made) in wanted {
            if guest.has_any_piece(piece) {
                guest.piece_taken(piece);
                queue.push(Change::Take { at: piece });
            }
            // A process that ended needs no piece; its change goes nowhere either.
            if let Ok(theirs) = guest.give_piece(piece, handle, made) {
                queue.push(Change::Give {
                    at: piece,
                    handle: theirs,
                });
            }
        }
        true
    }

    /// Moves late changes into the queue while it has room. `true` when none is left.
    fn queue_late(&mut self) -> bool {
        while let Some(&change) = self.late.front() {
            if !self.queue(change) {
                return false;
            }
            self.late.pop_front();
        }
        true
    }

    /// Gets every late change into the queue through `channel`, on which a thread of the
    /// process waits for the kernel's answer. `false` when the process is gone.
    fn catch_up(&mut self, channel: &Channel) -> bool {
        if self.queue.is_none() {
            return self.late.is_empty();
        }
        while !self.queue_late() {
            // The queue is full: the process applies what is queued and says so.
            channel.reply(Reply::Apply);
            if channel.next() != Some(Request::Applied) {
                return false;
            }
        }
        true
    }
}

impl Spaces for Guests {
    fn begin(&self, memory: &Arc<Pool>) {
        let _ = self.memory.set(memory.clone());
        let _ = self.owners.set(Owners::new(memory.len()));
    }

    fn addresses(&self) -> (u64, u64) {
        (x86_64::USER_START, x86_64::USER_END)
    }

    fn open(&self, queue_at: u64, queue_pages: u64) -> Option<u64> {
        let memory = self.memory.get()?.clone();
        let mut held = self.held();
        held.made += 1;
        let space = held.made;
        // The process starts with the space's first thread: a space the kernel makes and
        // never runs costs no host process.
        held.spaces.insert(
            space,
            Arc::new(Mutex::new(Space {
                memory,
                queue_at,
                queue_pages,
                queue: None,
                late: VecDeque::new(),
                last_drop: None,
                early: Vec::new(),
                copied: BTreeSet::new(),
                guest: None,
                files: BTreeMap::new(),
            })),
        );
        Some(space)
    }

    fn owners(&self) -> Option<&Owners> {
        self.owners.get()
    }

    fn bring(&self, at: u64, thread: Option<u64>) {
        if let Some(owners) = self.owners.get() {
            let _moving = self.moving();
            self.bring_pages(owners, &[at], thread);
        }
    }

    fn socket(&self, thread: u64, ipv6: bool, datagrams: bool) -> std::io::Result<usize> {
        let (_, known) = (self.thread(thread)).ok_or(std::io::ErrorKind::NotFound)?;
        let known = locked(&known);
        let kind = Socket {
            ipv6,
            datagrams,
            echoes: false,
        };
        known.guest.socket(&known.channel, kind)
    }

    fn echoes(&self, thread: u64, ipv6: bool) -> std::io::Result<usize> {
        let (_, known) = (self.thread(thread)).ok_or(std::io::ErrorKind::NotFound)?;
        let known = locked(&known);
        let kind = Socket {
            ipv6,
            datagrams: false,
            echoes: true,
        };
        known.guest.socket(&known.channel, kind)
    }

    fn names(&self, thread: u64, datagrams: bool) -> std::io::Result<usize> {
        let gone = std::io::ErrorKind::NotFound;
        let space = self.held().threads.get(&thread).map(|(space, _)| *space);
        let space = space.and_then(|space| self.space(space)).ok_or(gone)?;
        // The thread may be one that runs now, so it is not asked.
        let guest = locked(&space).guest.clone().ok_or(gone)?;
        let pipe = guest.names(datagrams)?;
        Ok(pipe.into_raw_handle() as usize)
    }

    fn proxy(&self, thread: u64) -> std::io::Result<(usize, dsx_kernel::links::Fetch)> {
        let gone = std::io::ErrorKind::NotFound;
        let space = self.held().threads.get(&thread).map(|(space, _)| *space);
        let space = space.and_then(|space| self.space(space)).ok_or(gone)?;
        // The thread may be one that runs now, so it is not asked.
        let guest = locked(&space).guest.clone().ok_or(gone)?;
        let pipe = guest.proxy()?;
        let fetch = Box::new(move |socket| guest.fetch(socket));
        Ok((pipe.into_raw_handle() as usize, fetch))
    }

    unsafe fn own_bytes(&self, at: u64, bytes: *mut u8, len: u64, write: bool) -> bool {
        let Some(owners) = self.owners.get() else {
            return false;
        };
        let page = at / PAGE * PAGE;
        if at - page + len > PAGE {
            return false;
        }
        let _moving = self.moving();
        let Owner::Space { space, .. } = owners.of(page) else {
            return false;
        };
        let Some(guest) = self.reachable(space) else {
            return false;
        };
        let len = len as usize;
        if write {
            // SAFETY: the caller's contract.
            let bytes = unsafe { std::slice::from_raw_parts(bytes, len) };
            guest.own_write(at, bytes).is_ok()
        } else {
            // SAFETY: the caller's contract.
            let bytes = unsafe { std::slice::from_raw_parts_mut(bytes, len) };
            guest.own_read(at, bytes).is_ok()
        }
    }

    fn own_copy(&self, to: u64, from: u64, thread: u64) -> bool {
        let Some((space, _)) = self.thread(thread) else {
            return false;
        };
        let _moving = self.moving();
        self.copy_into(to, from, space)
    }

    fn own_copy_for(&self, to: u64, from: u64, space: u64) -> bool {
        let _moving = self.moving();
        self.copy_into(to, from, space)
    }

    fn own_copy_beside(&self, to: u64, from: u64) -> bool {
        let Some(owners) = self.owners.get() else {
            return false;
        };
        let _moving = self.moving();
        let Owner::Space { space, .. } = owners.of(from) else {
            return false;
        };
        self.copy_into(to, from, space)
    }

    fn own_home(&self, at: u64, space: u64, guest: u64) -> bool {
        let (Some(owners), Some(memory)) = (self.owners.get(), self.memory.get()) else {
            return false;
        };
        if at % PAGE != 0 || guest % PAGE != 0 || at >= memory.len() {
            return false;
        }
        let _moving = self.moving();
        if owners.of(at) != Owner::Kernel || self.reachable(space).is_none() {
            return false;
        }
        let Some(its) = self.space(space) else {
            return false;
        };
        locked(&its).change(Change::Home {
            guest,
            pages: 1,
            at,
        });
        // The process copies the page while the kernel holds it still, and has it from its own
        // memory after.
        if !self.applied(space) {
            return false;
        }
        owners.set(at, Owner::Space { space, guest });
        let _ = memory.discard(at, PAGE);
        self.shut(at, 1, true);
        true
    }

    fn own_piece(&self, at: u64, space: Option<u64>) {
        if at % VIEW != 0 {
            return;
        }
        let mut own = locked(&self.own_pieces);
        match space {
            Some(space) => own.insert(at, space),
            None => own.remove(&at),
        };
    }

    fn user_word(
        &self,
        thread: u64,
        address: u64,
        op: u32,
        operand: u32,
        expected: u32,
    ) -> Option<u32> {
        let (space, _) = self.thread(thread)?;
        // The thread applies what is queued before it does it, so its pages are as the
        // kernel's tables say.
        if !self.applied_by(thread, space) {
            return None;
        }
        let (_, known) = self.thread(thread)?;
        let known = locked(&known);
        known.channel.reply(Reply::Word {
            address,
            op,
            operand,
            expected,
        });
        match known.channel.next()? {
            Request::Word(held) => held,
            _ => None,
        }
    }

    fn pieces_gone(&self, gone: &[(u64, u64)]) {
        let spaces: Vec<Arc<Mutex<Space>>> = self.held().spaces.values().cloned().collect();
        for space in spaces {
            let mut space = locked(&space);
            let Some(guest) = space.guest.clone() else {
                continue;
            };
            for &(at, made) in gone {
                // The process lets go of it once it has detached what it had of it: the host
                // has the memory back then.
                if guest.piece_gone(at, made) {
                    space.change(Change::Take { at });
                }
            }
        }
    }

    fn drop_pages(&self, at: u64, pages: u64) {
        let Some(owners) = self.owners.get() else {
            return;
        };
        for page in 0..pages {
            let at = at + page * PAGE;
            let owner = owners.of(at);
            owners.set(at, Owner::Kernel);
            if let Owner::Space { space, .. } = owner {
                self.shut(at, 1, false);
                // A space whose process went on with another program, or that is closed, has
                // none of its pages any more.
                if let Some(space) = self.space(space) {
                    let mut space = locked(&space);
                    if space.guest.is_some() {
                        space.change(Change::Drop { pages: 1, at });
                    }
                }
            }
        }
    }

    fn close(&self, space: u64, shared: bool) {
        if let (true, Some(owners)) = (shared, self.owners.get()) {
            let _moving = self.moving();
            self.bring_pages(owners, &owners.held_by(space), None);
        }
        // The process ends when the last hold on it goes: its threads' and this one. That is
        // after the others can go on.
        let gone = {
            let mut held = self.held();
            let (gone, left) = (std::mem::take(&mut held.threads).into_iter())
                .partition::<BTreeMap<_, _>, _>(|(_, (whose, _))| *whose == space);
            held.threads = left;
            (gone, held.spaces.remove(&space))
        };
        drop(gone);
    }

    fn map(&self, space: u64, guest: u64, pages: u64, at: u64, access: Access) {
        let Some(memory) = self.memory.get() else {
            return;
        };
        if at < memory.len() && memory.file_at(at).is_some() {
            // Pages of the kernel's image file, which the process maps from the file as it does
            // any file's ([`Space::for_process`]): the kernel's description of its types (BTF),
            // which a program may map. They are no pages of the pool, so nothing is given or
            // made ready for them.
            let space_of = space;
            let Some(space) = self.space(space) else {
                return;
            };
            let end = at + pages * PAGE;
            let mut from = at;
            {
                let mut space = locked(&space);
                while from < end && memory.file_at(from).is_some() {
                    let to = (from - from % VIEW + VIEW).min(end);
                    space.change(Change::Map {
                        guest: guest + (from - at),
                        pages: (to - from) / PAGE,
                        at: from,
                        access,
                    });
                    from = to;
                }
            }
            if from < end {
                self.map(
                    space_of,
                    guest + (from - at),
                    (end - from) / PAGE,
                    from,
                    access,
                );
            }
            return;
        }
        if at < memory.len() {
            // Held until the changes are queued: the page is then where its entry says.
            let _moving = self.moving();
            let (runs, fresh) = self.placed(space, guest, pages, at);
            for &(from, pages, _) in runs.iter().filter(|(.., own)| !own) {
                self.ready(from, pages * PAGE);
            }
            let Some(space) = self.space(space) else {
                return;
            };
            let mut space = locked(&space);
            let early: Vec<(u64, u64)> = match space.guest.is_none() {
                true => (0..pages)
                    .map(|page| (guest + page * PAGE, at + page * PAGE))
                    .filter(|(_, at)| fresh.contains(at) || space.copied.remove(at))
                    .collect(),
                false => Vec::new(),
            };
            for (from, pages, own) in runs {
                let guest = guest + (from - at);
                space.change(if own {
                    Change::MapOwn {
                        guest,
                        pages,
                        at: from,
                        access,
                    }
                } else {
                    Change::Map {
                        guest,
                        pages,
                        at: from,
                        access,
                    }
                });
            }
            // After the changes, which forget what they replace.
            space.early.extend(early);
            return;
        }
        let Some(space) = self.space(space) else {
            return;
        };
        let mut space = locked(&space);
        let end = at + pages * PAGE;
        let mut from = at;
        while from < end {
            // Pieces side by side in the room may be of different files.
            let to = (from - from % VIEW + VIEW).min(end);
            space.change(Change::Map {
                guest: guest + (from - at),
                pages: (to - from) / PAGE,
                at: from,
                access,
            });
            from = to;
        }
    }

    fn unmap(&self, space: u64, guest: u64, pages: u64) {
        if let Some(space) = self.space(space) {
            locked(&space).change(Change::Unmap { guest, pages });
        }
    }

    fn settle(&self, space: u64) {
        let Some(space) = self.space(space) else {
            return;
        };
        loop {
            // A thread that is not in its code has the changes before it runs on, so only a
            // process with one that runs is asked. A thread that starts to run meanwhile is
            // put in `running` before it looks for changes: either it is seen here, or it
            // sees the changes.
            let (guest, settled) = {
                let mut space = locked(&space);
                let Some(guest) = space.guest.clone() else {
                    return;
                };
                let runs = |(running, _): &(Arc<Guest>, u32)| Arc::ptr_eq(running, &guest);
                if !self.running().values().any(runs) {
                    return;
                }
                (guest, space.queue_late())
            };
            if !guest.settle() || settled {
                return;
            }
        }
    }

    fn forget_file(&self, file: u32) {
        let spaces: Vec<(u64, Arc<Mutex<Space>>)> = (self.held().spaces.iter())
            .map(|(&number, space)| (number, space.clone()))
            .collect();
        let had: Vec<(u64, Arc<Guest>, u32)> = (spaces.into_iter())
            .filter_map(|(number, space)| {
                let mut space = locked(&space);
                let theirs = space.files.remove(&file)?;
                Some((number, space.guest.clone()?, theirs))
            })
            .collect();
        for (space, guest, theirs) in had {
            // Also a process none of whose threads runs holds the file until it has applied the
            // changes that took the pages away.
            self.applied(space);
            guest.take_file(theirs);
        }
    }

    fn pass(&self, from: u64, to: u64, thread: u64) {
        let Some(memory) = self.memory.get() else {
            return;
        };
        let (known, old, next) = {
            let held = self.held();
            let mut theirs = held.threads.iter().filter(|(_, (space, _))| *space == from);
            let (Some((&only, (_, known))), None) = (theirs.next(), theirs.next()) else {
                return;
            };
            let (Some(old), Some(next)) = (held.spaces.get(&from), held.spaces.get(&to)) else {
                return;
            };
            if only != thread {
                return;
            }
            (known.clone(), old.clone(), next.clone())
        };
        // Pages move into the process's memory only while no other page moves.
        let early = { !locked(&next).early.is_empty() };
        let _moving = early.then(|| self.moving());
        let known = locked(&known);
        let (mut old, mut next) = (locked(&old), locked(&next));
        if next.guest.is_some() {
            return;
        }
        let (changes_at, changes_pages) = (next.queue_at, next.queue_pages);
        // The process has the new queue's piece through the old queue, before it reads the new
        // one.
        old.wants(changes_at - changes_at % VIEW);
        if !old.catch_up(&known.channel) {
            return;
        }
        known.channel.reply(Reply::Apply);
        if known.channel.next() != Some(Request::Applied) {
            return;
        }
        // The thread waits in the kernel, in the call that brings the new program.
        known.channel.reply(Reply::Renew {
            changes_at,
            changes_pages,
        });
        if known.channel.next() != Some(Request::Renewed) {
            return;
        }
        old.queue = None;
        next.queue = Some(Changes::new(memory.clone(), changes_at, changes_pages));
        next.guest = old.guest.take();
        self.adopt(to, &mut next);
        next.files = std::mem::take(&mut old.files);
        if let Some((space, _)) = self.held().threads.get_mut(&thread) {
            *space = to;
        }
    }

    fn thread_open(&self, space: u64) -> Option<u64> {
        let memory = self.memory.get()?.clone();
        let its_space = self.space(space)?;
        // Pages move into the new process's memory only while no other page moves.
        let early = { !locked(&its_space).early.is_empty() };
        let _moving = early.then(|| self.moving());
        let mut known = locked(&its_space);
        let (guest, channel) = match &known.guest {
            None => {
                let guest =
                    Guest::start(&self.program, &memory, known.queue_at, known.queue_pages).ok()?;
                known.queue = Some(Changes::new(memory, known.queue_at, known.queue_pages));
                let guest = Arc::new(guest);
                known.guest = Some(guest.clone());
                self.adopt(space, &mut known);
                let channel = guest.channel.clone();
                (guest, channel)
            }
            // Also when every thread of it has ended: the kernel starts a thread here when
            // it first runs it, and those before it may have ended by then.
            Some(guest) => (guest.clone(), guest.thread().ok()?),
        };
        drop(known);
        drop(_moving);
        let Some(Request::Start { place }) = channel.next() else {
            return None;
        };
        let mut held = self.held();
        held.made += 1;
        let thread = held.made;
        let made = Thread {
            guest,
            channel,
            place,
            owed: Owed::Nothing,
        };
        held.threads
            .insert(thread, (space, Arc::new(Mutex::new(made))));
        Some(thread)
    }

    fn thread_close(&self, thread: u64) {
        let gone = self.held().threads.remove(&thread);
        if let Some((_, thread)) = gone {
            locked(&thread).channel.reply(Reply::End);
        }
    }

    fn run(
        &self,
        processor: usize,
        thread: u64,
        registers: &mut Registers,
        set: bool,
        waiting: &AtomicU64,
    ) -> Left {
        let Some((space, known)) = self.thread(thread) else {
            return Left::Gone;
        };
        // The thread is this processor's until it is back: nobody else has a word for it.
        let mut known = locked(&known);
        // The kernel's newest word about the registers replaces an answer not yet had.
        if set {
            known.owed = Owed::Frame(to_frame(registers));
        } else if matches!(known.owed, Owed::Result) {
            known.owed = Owed::Returned(registers[spaces::AX]);
        }
        // Before it looks for changes, for `settle`. From here an interrupt takes the
        // thread out of its code, too.
        self.running()
            .insert(processor, (known.guest.clone(), known.place));
        let caught_up =
            (self.space(space)).is_some_and(|space| locked(&space).catch_up(&known.channel));
        if !caught_up {
            self.running().remove(&processor);
            return Left::Gone;
        }
        // An interrupt that waits already is seen now, and the thread keeps what it is owed
        // for its next run.
        if waiting.load(Ordering::Acquire) != 0 {
            self.running().remove(&processor);
            return Left::Interrupt;
        }
        let owed = std::mem::replace(&mut known.owed, Owed::Nothing);
        known.channel.reply(match owed {
            Owed::Frame(frame) => Reply::SetFrame(frame),
            Owed::Returned(result) => Reply::Return(result),
            Owed::Nothing | Owed::Result => Reply::Resume,
        });
        let request = known.channel.next();
        self.running().remove(&processor);
        match request {
            Some(Request::Syscall(call)) => {
                registers[spaces::ORIG_AX] = call.number;
                for (&place, argument) in spaces::ARGUMENTS.iter().zip(call.arguments) {
                    registers[place] = argument;
                }
                registers[spaces::IP] = call.next;
                known.owed = Owed::Result;
                Left::Syscall
            }
            Some(Request::Memory {
                address,
                write,
                execute,
            }) => Left::Memory {
                address,
                access: Access {
                    read: !write && !execute,
                    write,
                    execute,
                },
            },
            Some(Request::Fault { vector }) => Left::Fault {
                vector: vector.into(),
            },
            Some(Request::Debug { status }) => Left::Debug { status },
            // An interrupt took it out, or one did a while ago and the thread had already
            // left for something else: the kernel looks at what waits and runs it again.
            Some(Request::Stopped) => Left::Interrupt,
            _ => Left::Gone,
        }
    }

    fn interrupt(&self, processor: usize) {
        if let Some((guest, place)) = self.running().get(&processor) {
            guest.stop(*place);
        }
    }

    fn registers(&self, thread: u64, registers: &mut Registers) -> bool {
        let Some((_, known)) = self.thread(thread) else {
            return false;
        };
        let known = locked(&known);
        // A frame the thread has not had yet is what its registers are.
        if let Owed::Frame(frame) = &known.owed {
            from_frame(frame, registers);
            return true;
        }
        known.channel.reply(Reply::WantFrame);
        let Some(Request::Frame(frame)) = known.channel.next() else {
            return false;
        };
        from_frame(&frame, registers);
        if let Owed::Returned(result) = known.owed {
            registers[spaces::AX] = result;
        }
        true
    }

    fn extended(&self, thread: u64, at: u64, capacity: u64) -> Option<(u64, u64)> {
        self.ready(at, capacity);
        if !self.reach(thread, at, capacity) {
            return None;
        }
        let (_, known) = self.thread(thread)?;
        let known = locked(&known);
        known
            .channel
            .reply(Reply::WantExtended { at, len: capacity });
        match known.channel.next()? {
            Request::Extended { len, features } if len != 0 => Some((len, features)),
            _ => None,
        }
    }

    fn set_extended(&self, thread: u64, at: u64, len: u64) -> bool {
        if !self.reach(thread, at, len) {
            return false;
        }
        let Some((_, known)) = self.thread(thread) else {
            return false;
        };
        let known = locked(&known);
        known.channel.reply(Reply::SetExtended { at, len });
        known.channel.next() == Some(Request::ExtendedSet { taken: true })
    }

    fn set_debug(&self, thread: u64, registers: [u64; 5]) -> bool {
        let Some((_, known)) = self.thread(thread) else {
            return false;
        };
        let known = locked(&known);
        known.channel.reply(Reply::SetDebug(registers));
        known.channel.next() == Some(Request::DebugSet { taken: true })
    }
}

const _: () = assert!(x86_64::USER_START % PAGE == 0 && x86_64::USER_END % PAGE == 0);

//! The guest's processes, as the host of the guest's kernel runs them.
//!
//! The kernel keeps every process's page tables and decides everything about it. This is what
//! answers the kernel's calls ([`Spaces`]) with host processes: an address space of the
//! kernel is one guest process ([`Guest`]), a page the kernel maps is a change in that
//! process's queue, and a thread the kernel runs is a thread of that process, run until its
//! code needs the kernel.
//!
//! The kernel runs on one host thread. While its code runs, no thread of a guest process
//! does: each waits for the kernel's answer. So whatever the kernel asks of a process can be
//! said to any of the process's threads.

use crate::kernel::Guest;
use dsx_kernel::spaces::{self, Left, Registers, Spaces};
use dsx_memory::{Access, Change, Changes, Pool, PAGE, VIEW};
use dsx_syscall::x86_64::{self, FRAME as GUEST_FRAME};
use dsx_syscall::{Channel, Frame, Reply, Request};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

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
}

struct Thread {
    space: u64,
    guest: Arc<Guest>,
    channel: Arc<Channel>,
    place: u32,
    owed: Owed,
}

#[derive(Default)]
struct Held {
    memory: Option<Arc<Pool>>,
    spaces: BTreeMap<u64, Space>,
    threads: BTreeMap<u64, Thread>,
    made: u64,
}

/// The guest's processes on this host. One of these answers one kernel.
pub struct Guests {
    /// The program that is the host process of a guest process.
    program: PathBuf,
    held: Mutex<Held>,
    /// The thread whose code runs on each of the kernel's processors now, for an interrupt
    /// of that processor to take out of it.
    running: Mutex<BTreeMap<usize, (Arc<Guest>, u32)>>,
}

impl Guests {
    /// Guest processes that are each a run of `program`.
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            held: Mutex::default(),
            running: Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn running(&self) -> MutexGuard<'_, BTreeMap<usize, (Arc<Guest>, u32)>> {
        self.running.lock().unwrap_or_else(|held| held.into_inner())
    }
}

impl Space {
    /// Queues a change behind every change before it.
    fn change(&mut self, change: Change) {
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
        self.queue.as_ref().is_some_and(|queue| queue.push(change))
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
        if at < self.memory.len() {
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
        self.held().memory = Some(memory.clone());
    }

    fn addresses(&self) -> (u64, u64) {
        (x86_64::USER_START, x86_64::USER_END)
    }

    fn open(&self, queue_at: u64, queue_pages: u64) -> Option<u64> {
        let mut held = self.held();
        let memory = held.memory.clone()?;
        held.made += 1;
        let space = held.made;
        // The process starts with the space's first thread: a space the kernel makes and
        // never runs costs no host process.
        held.spaces.insert(
            space,
            Space {
                memory,
                queue_at,
                queue_pages,
                queue: None,
                late: VecDeque::new(),
                guest: None,
                files: BTreeMap::new(),
            },
        );
        Some(space)
    }

    fn close(&self, space: u64) {
        let mut held = self.held();
        // The process ends when the last hold on it goes: its threads' and this one.
        held.threads.retain(|_, thread| thread.space != space);
        held.spaces.remove(&space);
    }

    fn map(&self, space: u64, guest: u64, pages: u64, at: u64, access: Access) {
        let mut held = self.held();
        let Some(space) = held.spaces.get_mut(&space) else {
            return;
        };
        let end = at + pages * PAGE;
        let mut from = at;
        while from < end {
            // Pieces side by side in the room may be of different files.
            let to = match from < space.memory.len() {
                true => end,
                false => (from - from % VIEW + VIEW).min(end),
            };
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
        if let Some(space) = self.held().spaces.get_mut(&space) {
            space.change(Change::Unmap { guest, pages });
        }
    }

    fn settle(&self, space: u64) {
        loop {
            // A thread that is not in its code has the changes before it runs on, so only a
            // process with one that runs is asked. A thread that starts to run meanwhile is
            // put in `running` before it looks for changes: either it is seen here, or it
            // sees the changes.
            let (guest, settled) = {
                let mut held = self.held();
                let Some(space) = held.spaces.get_mut(&space) else {
                    return;
                };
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
        let had: Vec<(u64, Arc<Guest>, u32)> = self
            .held()
            .spaces
            .iter_mut()
            .filter_map(|(&number, space)| {
                let theirs = space.files.remove(&file)?;
                Some((number, space.guest.clone()?, theirs))
            })
            .collect();
        for (space, guest, theirs) in had {
            // Also a process none of whose threads runs holds the file until it has applied the
            // changes that took the pages away.
            loop {
                let queued = self
                    .held()
                    .spaces
                    .get_mut(&space)
                    .is_none_or(Space::queue_late);
                if !guest.settle() || queued {
                    break;
                }
            }
            guest.take_file(theirs);
        }
    }

    fn pass(&self, from: u64, to: u64, thread: u64) {
        let mut held = self.held();
        let Held {
            memory,
            spaces,
            threads,
            ..
        } = &mut *held;
        let Some(memory) = memory else { return };
        if threads.values().filter(|known| known.space == from).count() != 1 {
            return;
        }
        let Some(known) = threads.get_mut(&thread).filter(|it| it.space == from) else {
            return;
        };
        let Some(next) = spaces.get(&to).filter(|next| next.guest.is_none()) else {
            return;
        };
        let (changes_at, changes_pages) = (next.queue_at, next.queue_pages);
        // The thread waits in the kernel, in the call that brings the new program.
        known.channel.reply(Reply::Renew {
            changes_at,
            changes_pages,
        });
        if known.channel.next() != Some(Request::Renewed) {
            return;
        }
        known.space = to;
        let (guest, files) = spaces.get_mut(&from).map_or_else(Default::default, |old| {
            old.queue = None;
            (old.guest.take(), std::mem::take(&mut old.files))
        });
        if let Some(next) = spaces.get_mut(&to) {
            next.queue = Some(Changes::new(memory.clone(), changes_at, changes_pages));
            next.guest = guest;
            next.files = files;
        }
    }

    fn thread_open(&self, space: u64) -> Option<u64> {
        let mut held = self.held();
        let memory = held.memory.clone()?;
        let known = held.spaces.get_mut(&space)?;
        let (guest, channel) = match &known.guest {
            None => {
                let guest =
                    Guest::start(&self.program, &memory, known.queue_at, known.queue_pages).ok()?;
                known.queue = Some(Changes::new(memory, known.queue_at, known.queue_pages));
                let guest = Arc::new(guest);
                known.guest = Some(guest.clone());
                let channel = guest.channel.clone();
                (guest, channel)
            }
            // Also when every thread of it has ended: the kernel starts a thread here when
            // it first runs it, and those before it may have ended by then.
            Some(guest) => (guest.clone(), guest.thread().ok()?),
        };
        let Some(Request::Start { place }) = channel.next() else {
            return None;
        };
        held.made += 1;
        let thread = held.made;
        held.threads.insert(
            thread,
            Thread {
                space,
                guest,
                channel,
                place,
                owed: Owed::Nothing,
            },
        );
        Some(thread)
    }

    fn thread_close(&self, thread: u64) {
        if let Some(thread) = self.held().threads.remove(&thread) {
            thread.channel.reply(Reply::End);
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
        let channel = {
            let mut held = self.held();
            let Held {
                spaces, threads, ..
            } = &mut *held;
            let Some(known) = threads.get_mut(&thread) else {
                return Left::Gone;
            };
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
            let caught_up = spaces
                .get_mut(&known.space)
                .is_some_and(|space| space.catch_up(&known.channel));
            if !caught_up {
                self.running().remove(&processor);
                return Left::Gone;
            }
            known.channel.clone()
        };
        // An interrupt that waits already is seen now, and the thread keeps what it is owed
        // for its next run.
        if waiting.load(Ordering::Acquire) != 0 {
            self.running().remove(&processor);
            return Left::Interrupt;
        }
        let owed = match self.held().threads.get_mut(&thread) {
            Some(known) => std::mem::replace(&mut known.owed, Owed::Nothing),
            None => Owed::Nothing,
        };
        channel.reply(match owed {
            Owed::Frame(frame) => Reply::SetFrame(frame),
            Owed::Returned(result) => Reply::Return(result),
            Owed::Nothing | Owed::Result => Reply::Resume,
        });
        let request = channel.next();
        self.running().remove(&processor);
        match request {
            Some(Request::Syscall(call)) => {
                registers[spaces::ORIG_AX] = call.number;
                for (&place, argument) in spaces::ARGUMENTS.iter().zip(call.arguments) {
                    registers[place] = argument;
                }
                if let Some(known) = self.held().threads.get_mut(&thread) {
                    known.owed = Owed::Result;
                }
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
        let mut held = self.held();
        let Some(known) = held.threads.get_mut(&thread) else {
            return false;
        };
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
        let held = self.held();
        let known = held.threads.get(&thread)?;
        known
            .channel
            .reply(Reply::WantExtended { at, len: capacity });
        match known.channel.next()? {
            Request::Extended { len, features } if len != 0 => Some((len, features)),
            _ => None,
        }
    }

    fn set_extended(&self, thread: u64, at: u64, len: u64) -> bool {
        let held = self.held();
        let Some(known) = held.threads.get(&thread) else {
            return false;
        };
        known.channel.reply(Reply::SetExtended { at, len });
        known.channel.next() == Some(Request::ExtendedSet { taken: true })
    }
}

const _: () = assert!(x86_64::USER_START % PAGE == 0 && x86_64::USER_END % PAGE == 0);

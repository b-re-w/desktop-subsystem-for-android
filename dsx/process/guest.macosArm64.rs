//! What runs inside the host process of a guest process on macOS: each guest thread's code
//! runs in the process's compartment of Hypervisor.framework, as on Windows.
//!
//! The process maps the pieces of the pool that the kernel's process gives it: the one that holds
//! its queue of changes when it meets it ([dsx_memory::peer::meet]), and the others as the queue
//! says. It lets go of each that the kernel is done with, and keeps its own pages in one memory
//! entry of its own. The files the kernel's changes name come over the files' socket, each to the
//! descriptor the change names it by; whatever else is handed over comes over the handing socket.
//!
//! Two more host threads wait for the kernel's word while every guest thread may be busy
//! with its code: one sleeps on the process's line of stops, since only this process can take
//! a thread out of its compartment, and one on the process's control channel, to start the
//! threads the kernel asks for, and those that answer names. The first also lets go of memory the
//! kernel is done with while every guest thread waits: the host has a piece of the pool back
//! only when no process maps it any more.

use super::{end_with, live, word_op, Failure, FAILED};
use crate::kernel::{receive, send_all, BELL, CONTROL_PLACE, FILES_SOCKET, HAND_SOCKET};
use crate::registers;
use crate::socket::HostSocket;
use crate::Start;
use crate::{names, proxy};
use dsx_kernel::spaces::WORD_LOAD;
use dsx_memory::{AddressSpace, Changes, OwnPages, Pool};
use dsx_syscall::channel::Socket;
use dsx_syscall::{Channel, Compartment, Reply, Request, Stops, SyscallTrap};
use std::io::BufRead;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A host thread runs a guest thread's code in the compartment and waits; what it needs of
/// its own stack is small and does not grow with the guest's. The threads that sleep on the
/// line of stops and on the control channel have the same: they reach the compartment too, and
/// the one who reaches a compartment that rests makes it again, which takes the host about
/// 70 KiB of the stack. What a thread does not use is address space and no memory.
const HOST_STACK: usize = 256 << 10;

/// How long all threads of the process wait before it gives up its compartment, a few MiB of
/// the computer's memory. It maps only the pieces of the pool it was given, which cost the
/// host page tables for those pieces alone, and keeps them. To make it again takes about
/// 10 ms, so a process that works every few seconds keeps them. That a wait is a long one is
/// nothing that happens: only the time says it, so the wait itself ends once for this, and then
/// goes on for as long as it takes.
const LONG: Duration = Duration::from_secs(30);

/// The whole life of a guest process's host process, from the line the kernel's process
/// started it with to the status it ends with.
pub fn main(input: impl BufRead) -> i32 {
    crate::crash::follow_kernel();
    crate::crash::end_with_panics();
    live(input, run)
}

/// What the threads of a guest process share.
struct Process {
    compartment: Compartment,
    /// The address space, and the queue the kernel's changes to it come through. A thread
    /// takes the queued changes and applies them under the one lock, so they are applied in
    /// the order the kernel made them.
    memory: Mutex<(AddressSpace, Changes)>,
    /// The kernel's memory, where it has a thread's extended state written and read.
    pool: Arc<Pool>,
}

impl Process {
    /// Applies the changes the kernel queued, for code that runs or is about to.
    fn apply(&self) -> Result<(), Failure> {
        let _awake = self.compartment.awake()?;
        self.apply_as_it_is()
    }

    /// Applies the changes the kernel queued, whether the process's code is to run or not. A
    /// compartment that rests goes on resting: the changes hold for it when it is made again.
    fn apply_as_it_is(&self) -> Result<(), Failure> {
        let mut memory = self.memory.lock().unwrap_or_else(|held| held.into_inner());
        let (space, changes) = &mut *memory;
        follow(space, changes, &self.compartment)
    }
}

/// Applies the changes in the queue `changes` to `space`, with the files they name.
fn follow(
    space: &mut AddressSpace,
    changes: &Changes,
    compartment: &Compartment,
) -> Result<(), Failure> {
    changes.apply_with_files(
        space,
        |_| {
            take_files();
            Ok(())
        },
        |space, taken| Ok(space.apply(compartment, taken)?),
    )
}

/// Puts the files the kernel's process sent for its queued changes at the descriptors they are
/// named by, and closes those it took back. The kernel sent them before it queued the changes.
fn take_files() {
    while let Some((number, file)) = receive::<4>(FILES_SOCKET, true) {
        let number = u32::from_ne_bytes(number) as i32;
        match file {
            // SAFETY: the number is one the kernel's process keeps for this file alone.
            Some(file) => unsafe {
                libc::dup2(file.as_raw_fd(), number);
                libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC);
            },
            // SAFETY: as above.
            None => unsafe {
                libc::close(number);
            },
        }
    }
}

/// The descriptor the kernel's process handed over just before its request.
fn handed() -> Result<OwnedFd, Failure> {
    match receive::<1>(HAND_SOCKET, false) {
        Some((_, Some(fd))) => Ok(fd),
        _ => Err("the kernel's process handed nothing over".into()),
    }
}

fn run(start: Start) -> Result<i32, Failure> {
    // SAFETY: the kernel's process made these handles for this process alone, and nothing
    // else here uses them.
    crate::tie::follow_parent()?;
    let (channel, control, stops) = unsafe {
        (
            Channel::open([start.channel[0], 0, 0], Channel::SPIN)?,
            Channel::open(start.control, Channel::SPIN)?,
            Stops::open(start.stops)?,
        )
    };
    // SAFETY: the descriptor the process was started with for this, which it never closes.
    unsafe { channel.rings(BELL as usize) };
    // The process's own pages go into an entry that the kernel's process made and reaches too.
    // It is answered with the piece of the pool that holds the queue as well.
    let (pieces, own) = dsx_memory::peer::meet()?;
    let own = OwnPages::of(own, start.pool_len)?;
    let pool = Arc::new(Pool::open(pieces, start.pool_len)?);
    let changes = Changes::new(pool.clone(), start.changes_at, start.changes_pages);
    let process = Arc::new(Process {
        compartment: Compartment::new(SyscallTrap::Target)?,
        memory: Mutex::new((AddressSpace::with_own_pages(pool.clone(), own), changes)),
        pool,
    });
    // The thread lives as long as the process: it has no end of its own to wait for.
    let asked = process.clone();
    std::thread::Builder::new()
        .name("stops".into())
        .stack_size(HOST_STACK)
        .spawn(move || loop {
            let dsx_syscall::stop::Asked {
                places,
                apply,
                leave,
                // Of threads that enter the kernel's code, which none does here.
                lost: _,
            } = stops.next();
            if leave {
                // The kernel's code runs in no compartment on this processor: nothing of its work is
                // here.
                crate::ended::now(FAILED)
            }
            for place in places {
                if let Err(error) = asked.compartment.stop(place) {
                    // The kernel waits to hear from a thread that this process cannot stop.
                    eprintln!("the guest process cannot run: {error}");
                    crate::crash::leave(FAILED)
                }
            }
            if apply {
                let applied = asked.apply_as_it_is();
                asked.compartment.fold();
                if let Err(error) = applied {
                    eprintln!("the guest process cannot run: {error}");
                    std::process::exit(FAILED)
                }
            }
        })?;
    // The threads the kernel starts after the first. The thread says it waits, and the
    // kernel's answer is the next thread to start.
    let starts = process.clone();
    std::thread::Builder::new()
        .name("threads".into())
        .stack_size(HOST_STACK)
        .spawn(move || loop {
            let started = match control.request(Request::Spawned) {
                Some(Reply::Spawn(_)) => handed().and_then(|fd| spawn(&starts, fd)),
                // The kernel took something away while a thread of the process runs its code.
                // The thread is taken out of the compartment to forget it, and goes on.
                Some(Reply::Apply) => starts.apply().map(|()| {
                    control.request(Request::Applied);
                }),
                Some(Reply::Names(asked)) => names::handed()
                    .map(|pipe| names::answer(pipe, asked.datagrams))
                    .map_err(Into::into),
                Some(Reply::Proxy(number)) => proxy::answer_handed(number).map_err(Into::into),
                Some(Reply::Socket(kind)) => {
                    // It is closed before the control does what it is asked next.
                    let made = send_socket(kind, CONTROL_PLACE);
                    control.request(Request::Socket(match &made {
                        Ok(_) => Ok(0),
                        Err(error) => Err(error.raw_os_error().unwrap_or_default()),
                    }));
                    Ok(())
                }
                Some(other) => Err(format!("the kernel asked the control for {other:?}").into()),
                // The kernel's process is gone: there is nothing this process can do alone.
                None => std::process::exit(FAILED),
            };
            if let Err(error) = started {
                eprintln!("the guest process cannot run: {error}");
                crate::crash::leave(FAILED)
            }
        })?;
    // The process ends when the kernel says so, on whichever thread it says it, or lets go of
    // it. Until then the first thread is a thread like the others, and may end before them;
    // this thread then waits for the end.
    end_with(thread(&process, channel));
    loop {
        std::thread::park();
    }
}

/// Makes a socket, which goes over the handing socket behind `place`, where the one is that was asked
/// for it. The kernel's process takes it there once it hears that it was made.
fn send_socket(kind: Socket, place: u32) -> std::io::Result<HostSocket> {
    let socket = HostSocket::new(kind)?;
    let handle = socket.handle() as i32;
    send_all(HAND_SOCKET, &place.to_ne_bytes(), Some(handle))?;
    Ok(socket)
}

/// Starts the guest thread whose channel the kernel's process handed over as d.
fn spawn(process: &Arc<Process>, fd: OwnedFd) -> Result<(), Failure> {
    // SAFETY: the kernel's process handed the descriptor over for this process's new thread, and
    // nothing else here uses it.
    let channel = unsafe { Channel::open([fd.into_raw_fd() as usize, 0, 0], Channel::SPIN)? };
    // SAFETY: the descriptor the process was started with for this, which it never closes.
    unsafe { channel.rings(BELL as usize) };
    let process = process.clone();
    std::thread::Builder::new()
        .stack_size(HOST_STACK)
        .spawn(move || end_with(thread(&process, channel)))?;
    Ok(())
}

/// One guest thread, from its first request to its end. `Some` is the status the whole
/// process ends with; `None` means only this thread ended.
fn thread(process: &Process, channel: Channel) -> Result<Option<i32>, Failure> {
    let compartment = &process.compartment;
    let mut thread = compartment.thread(registers::START, registers::START)?;

    // The last thread that began to wait finds that the others wait for as long already. A wait
    // may end a little early, so this does not ask for all of it.
    let rest = || {
        if let Err(error) = compartment.rest(LONG * 9 / 10) {
            // It is as it was: the process only keeps more than it has to.
            eprintln!("the guest process cannot rest: {error}");
        }
        // Each thread that waits this long comes here once, also when others of the process work.
        crate::stack::give_back();
    };
    let mut request = Request::Start {
        place: thread.place() as u32,
    };
    // The socket the kernel takes a handle of before it answers.
    let mut _made = None;
    loop {
        // The kernel's process is gone: there is nothing this process can do alone.
        let Some(reply) = channel.request_or_after(request, LONG, &rest) else {
            return Ok(Some(FAILED));
        };
        _made = None;
        // No code runs after these. The kernel closes the address space of a process that ends
        // before its threads, so there may be no queue of changes to read any more.
        match reply {
            Reply::End => return Ok(None),
            Reply::Exit(status) => return Ok(Some(status)),
            _ => {}
        }
        // Whatever comes next, the code must not run on an address space the kernel has
        // already changed.
        process.apply()?;
        match reply {
            Reply::Return(result) => registers::set_result(&thread, result)?,
            Reply::Resume => {}
            Reply::Apply => {
                request = Request::Applied;
                continue;
            }
            Reply::WantFrame => {
                request = Request::Frame(registers::frame(&thread)?);
                continue;
            }
            Reply::SetFrame(frame) => registers::set_frame(&mut thread, &frame)?,
            Reply::WantState => {
                let area = thread.extended()?;
                // One longer than the channel has room for is not told: the kernel hears 0.
                let fits = channel.leave_state(&area);
                request = Request::Extended {
                    len: if fits { area.len() as u64 } else { 0 },
                    features: registers::features(&thread),
                };
                continue;
            }
            Reply::SetState { len } => {
                let _awake = compartment.awake()?;
                let taken = match channel.state_left(len) {
                    Some(area) => thread.set_extended(&area)?,
                    None => false,
                };
                request = Request::ExtendedSet { taken };
                continue;
            }
            // A processor that refuses them leaves the thread as it was: the kernel hears so. Each
            // kind of processor takes its own kernel's registers alone.
            Reply::SetDebug(words) => {
                request = Request::DebugSet {
                    taken: registers::set_debug(&thread, words),
                };
                continue;
            }
            Reply::SetDebugPairs(pairs) => {
                request = Request::DebugSet {
                    taken: registers::set_debug_pairs(&thread, &pairs),
                };
                continue;
            }
            Reply::SetKeys { keys, enabled } => {
                request = Request::KeysSet {
                    taken: registers::set_keys(&thread, &keys, enabled),
                };
                continue;
            }
            Reply::Renew {
                changes_at,
                changes_pages,
                ..
            } => {
                let _awake = compartment.awake()?;
                // The new program's thread is this one.
                thread.begin(registers::START, registers::START)?;
                let mut memory = process
                    .memory
                    .lock()
                    .unwrap_or_else(|held| held.into_inner());
                memory.0.clear(compartment)?;
                // The old queue's pages are the kernel's again once this is answered.
                memory.1 = Changes::new(process.pool.clone(), changes_at, changes_pages);
                request = Request::Renewed;
                continue;
            }
            Reply::Word {
                address,
                op,
                operand,
                expected,
            } => {
                let _awake = compartment.awake()?;
                let mut memory = process
                    .memory
                    .lock()
                    .unwrap_or_else(|held| held.into_inner());
                let (space, changes) = &mut *memory;
                follow(space, changes, compartment)?;
                let held = space.word(address, op != WORD_LOAD).and_then(|word| {
                    // SAFETY: the word is aligned, in a page attached for it, which stays
                    // while the address space is held; the process's code reaches it at once,
                    // and an atomic is valid for any bytes.
                    let word = unsafe { &*word.cast::<AtomicU32>() };
                    word_op(word, op, operand, expected)
                });
                request = Request::Word(held);
                continue;
            }
            Reply::Socket(kind) => {
                request = Request::Socket(match send_socket(kind, thread.place() as u32) {
                    Ok(socket) => {
                        _made = Some(socket);
                        Ok(0)
                    }
                    Err(error) => Err(error.raw_os_error().unwrap_or_default()),
                });
                continue;
            }
            // A process of this host is made anew for each program.
            Reply::Empty => return Err("the kernel asked for an empty process".into()),
            // Threads start through the control channel, never through a thread's own.
            Reply::Spawn(_) => return Err("the kernel asked a thread to start another".into()),
            Reply::Names(_) => return Err("the kernel asked a thread for names".into()),
            Reply::Proxy(_) => return Err("the kernel asked a thread for a way".into()),
            Reply::Files(_) => return Err("the kernel asked a thread what it holds".into()),
            Reply::LetGo(_) => return Err("the kernel asked a thread to let go of files".into()),
            Reply::Release(_) => return Err("the kernel asked a thread to let go of pages".into()),
            // The kernel's code is in no compartment on this host.
            Reply::Enter { .. } | Reply::GoOutside => {
                return Err("the kernel asked for its code in the compartment".into())
            }
            // The state goes through the channel: the process may not have that part of the pool.
            Reply::WantExtended { .. } | Reply::SetExtended { .. } => {
                return Err("the kernel asked for the thread's state in the pool".into())
            }
            // Only a host whose kernel is Linux runs a guest's code with no compartment, where the
            // host's kernel carries out calls and holds descriptors of the guest's.
            Reply::Pass(_)
            | Reply::Host(_)
            | Reply::Wait { .. }
            | Reply::TakeDescriptor { .. }
            | Reply::Narrow { .. } => {
                return Err("the kernel asked a compartment's thread to pass a call".into())
            }
            Reply::End | Reply::Exit(_) => unreachable!("a thread that ends does so above"),
        }
        let exit = thread.run()?;
        request = registers::request(&thread, exit)?;
        if let Request::Syscall(call) = &request {
            crate::inputs::leave(&channel, call, |at, words| {
                (process.memory.try_lock()).is_ok_and(|memory| memory.0.own_words(at, words))
            });
        }
        if registers::wanted_whole(&request) {
            channel.leave_frame(&registers::frame(&thread)?);
        }
    }
}

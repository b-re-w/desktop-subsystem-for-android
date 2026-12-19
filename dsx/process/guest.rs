//! What runs inside the host process of a guest process.
//!
//! One host thread for each guest thread, and one loop in each: run the code in the
//! compartment until it needs the kernel, tell the kernel's process why it stopped, do what
//! the kernel answers, and run again. Nothing here decides anything about the guest; the
//! kernel does.
//!
//! Two more host threads wait for the kernel's word while every guest thread may be busy
//! with its code: one sleeps on the process's line of stops, since only this process can take
//! a thread out of its compartment, and one on the process's control channel, to start the
//! threads the kernel asks for, and those that answer names.

use crate::socket::HostSocket;
use crate::Start;
use crate::{names, proxy};
use dsx_memory::{AddressSpace, Changes, Pool, VIEW};
use dsx_syscall::x86_64::{self, Reg, Value};
use dsx_syscall::{Call, Channel, Compartment, Exit, Frame, Reply, Request, Stops, SyscallTrap};
use std::io::BufRead;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The status of a guest process whose host process could not run it: the kernel's process
/// is gone, or the host refused something the process cannot run without.
pub const FAILED: i32 = 125;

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

type Failure = Box<dyn std::error::Error>;

/// The whole life of a guest process's host process, from the line the kernel's process
/// started it with to the status it ends with.
pub fn main(mut input: impl BufRead) -> i32 {
    let mut line = String::new();
    let start = match input.read_line(&mut line) {
        Ok(_) => Start::from_line(&line),
        Err(_) => None,
    };
    let Some(start) = start else {
        eprintln!("this program is started by a guest's kernel, not by hand");
        return FAILED;
    };
    match run(start) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("the guest process cannot run: {error}");
            FAILED
        }
    }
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
    /// Applies the changes the kernel queued.
    fn apply(&self) -> Result<(), Failure> {
        let _awake = self.compartment.awake()?;
        let mut memory = self.memory.lock().unwrap_or_else(|held| held.into_inner());
        let (space, changes) = &mut *memory;
        Ok(changes.apply(|taken| space.apply(&self.compartment, taken))?)
    }
}

/// A futex's operation on `word`, or a compare and exchange, and what the word held before.
/// `None` for an operation there is none of.
fn word_op(word: &AtomicU32, op: u32, operand: u32, expected: u32) -> Option<u32> {
    use dsx_kernel::spaces::{WORD_ADD, WORD_ANDN, WORD_CMPXCHG, WORD_OR, WORD_SET, WORD_XOR};
    let order = Ordering::SeqCst;
    Some(match op {
        WORD_SET => word.swap(operand, order),
        WORD_ADD => word.fetch_add(operand, order),
        WORD_OR => word.fetch_or(operand, order),
        WORD_ANDN => word.fetch_and(!operand, order),
        WORD_XOR => word.fetch_xor(operand, order),
        WORD_CMPXCHG => match word.compare_exchange(expected, operand, order, order) {
            Ok(held) | Err(held) => held,
        },
        _ => return None,
    })
}

/// More than any processor's XSAVE area: a longer one is not an area.
const EXTENDED_MOST: u64 = 64 << 10;

fn run(start: Start) -> Result<i32, Failure> {
    // SAFETY: the kernel's process made these handles for this process alone, and nothing
    // else here uses them.
    let (pool, channel, control, stops) = unsafe {
        let pool = Pool::open(start.pool_len)?;
        // The piece that holds the queue is the first one the process has; the queue gives it
        // the others.
        pool.give(start.changes_at - start.changes_at % VIEW, start.pool)?;
        (
            Arc::new(pool),
            Channel::open(start.channel, Channel::SPIN)?,
            Channel::open(start.control, Channel::SPIN)?,
            Stops::open(start.stops)?,
        )
    };
    let changes = Changes::new(pool.clone(), start.changes_at, start.changes_pages);
    let process = Arc::new(Process {
        compartment: Compartment::new(SyscallTrap::Target)?,
        memory: Mutex::new((
            AddressSpace::with_own(pool.clone(), (start.own_at != 0).then_some(start.own_at)),
            changes,
        )),
        pool,
    });
    // The thread lives as long as the process: it has no end of its own to wait for.
    let asked = process.clone();
    std::thread::Builder::new()
        .name("stops".into())
        .stack_size(HOST_STACK)
        .spawn(move || loop {
            for place in stops.next() {
                if let Err(error) = asked.compartment.stop(place) {
                    // The kernel waits to hear from a thread that this process cannot stop.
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
                Some(Reply::Spawn(handles)) => spawn(&starts, handles),
                // The kernel took something away while a thread of the process runs its code.
                // The thread is taken out of the compartment to forget it, and goes on.
                Some(Reply::Apply) => starts.apply().map(|()| {
                    control.request(Request::Applied);
                }),
                Some(Reply::Names(asked)) => {
                    names::answer(asked);
                    Ok(())
                }
                Some(Reply::Proxy(pipe)) => {
                    proxy::answer(pipe);
                    Ok(())
                }
                Some(other) => Err(format!("the kernel asked the control for {other:?}").into()),
                // The kernel's process is gone: there is nothing this process can do alone.
                None => std::process::exit(FAILED),
            };
            if let Err(error) = started {
                eprintln!("the guest process cannot run: {error}");
                std::process::exit(FAILED)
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

/// Starts the guest thread whose channel the kernel's process made these handles of.
fn spawn(process: &Arc<Process>, handles: [usize; 3]) -> Result<(), Failure> {
    // SAFETY: the kernel's process made these handles for this process's new thread, and
    // nothing else here uses them.
    let channel = unsafe { Channel::open(handles, Channel::SPIN)? };
    let process = process.clone();
    std::thread::Builder::new()
        .stack_size(HOST_STACK)
        .spawn(move || end_with(thread(&process, channel)))?;
    Ok(())
}

/// Ends the process if that is how a thread's loop ended; returns when only the thread ended.
///
/// A process none of whose threads runs is not over: the kernel may have made another that it
/// has not started here yet. The kernel lets go of the process when it is over, and this
/// process ends with that.
fn end_with(ended: Result<Option<i32>, Failure>) {
    match ended {
        Ok(None) => {}
        // The other threads stop here with the process, wherever they are: that is what the
        // kernel decided, or there is nothing they could go on with.
        Ok(Some(status)) => std::process::exit(status),
        Err(error) => {
            eprintln!("the guest process cannot run: {error}");
            std::process::exit(FAILED)
        }
    }
}

/// One guest thread, from its first request to its end. `Some` is the status the whole
/// process ends with; `None` means only this thread ended.
fn thread(process: &Process, channel: Channel) -> Result<Option<i32>, Failure> {
    let compartment = &process.compartment;
    let mut thread = compartment.thread(x86_64::USER_START, x86_64::USER_START)?;

    // The last thread that began to wait finds that the others wait for as long already. A wait
    // may end a little early, so this does not ask for all of it.
    let rest = || {
        if let Err(error) = compartment.rest(LONG * 9 / 10) {
            // It is as it was: the process only keeps more than it has to.
            eprintln!("the guest process cannot rest: {error}");
        }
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
        // Whatever comes next, the code must not run on an address space the kernel has
        // already changed.
        process.apply()?;
        match reply {
            Reply::Return(result) => thread.set(&[(Reg::Rax, Value::Word(result))])?,
            Reply::Resume => {}
            Reply::Apply => {
                request = Request::Applied;
                continue;
            }
            Reply::WantFrame => {
                let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
                frame[..x86_64::FRAME.len()].copy_from_slice(&thread.frame()?);
                request = Request::Frame(Box::new(frame));
                continue;
            }
            Reply::SetFrame(frame) => {
                let mut registers = [0; x86_64::FRAME.len()];
                registers.copy_from_slice(&frame[..x86_64::FRAME.len()]);
                thread.set_frame(&registers)?;
            }
            Reply::WantExtended { at, len } => {
                let area = thread.extended()?;
                let _awake = compartment.awake()?;
                // A place too small, or not in the pool, holds nothing: the kernel hears 0.
                let fits = area.len() as u64 <= len && process.pool.write(at, &area).is_ok();
                request = Request::Extended {
                    len: if fits { area.len() as u64 } else { 0 },
                    features: thread.features(),
                };
                continue;
            }
            Reply::SetExtended { at, len } => {
                let mut area = vec![0; len.min(EXTENDED_MOST) as usize];
                let _awake = compartment.awake()?;
                let taken = len <= EXTENDED_MOST
                    && process.pool.read(at, &mut area).is_ok()
                    && thread.set_extended(&area)?;
                request = Request::ExtendedSet { taken };
                continue;
            }
            Reply::SetDebug(registers) => {
                // A processor that refuses them leaves the thread as it was: the kernel hears so.
                request = Request::DebugSet {
                    taken: thread.set_debug(registers).unwrap_or(false),
                };
                continue;
            }
            Reply::Renew {
                changes_at,
                changes_pages,
            } => {
                let _awake = compartment.awake()?;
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
                changes.apply(|taken| space.apply(compartment, taken))?;
                let held = space.word(address).and_then(|word| {
                    // SAFETY: the word is aligned, in a page attached for writing, which stays
                    // while the address space is held; the process's code reaches it at once,
                    // and an atomic is valid for any bytes.
                    let word = unsafe { &*word.cast::<AtomicU32>() };
                    word_op(word, op, operand, expected)
                });
                request = Request::Word(held);
                continue;
            }
            Reply::Socket(kind) => {
                request = Request::Socket(match HostSocket::new(kind) {
                    Ok(socket) => {
                        let handle = socket.handle();
                        _made = Some(socket);
                        Ok(handle)
                    }
                    Err(error) => Err(error.raw_os_error().unwrap_or_default()),
                });
                continue;
            }
            // Threads start through the control channel, never through a thread's own.
            Reply::Spawn(_) => return Err("the kernel asked a thread to start another".into()),
            Reply::Names(_) => return Err("the kernel asked a thread for names".into()),
            Reply::Proxy(_) => return Err("the kernel asked a thread for a way".into()),
            // Only a host whose kernel is Linux runs a guest's code with no compartment, where the
            // host's kernel carries out calls and holds descriptors of the guest's.
            Reply::Pass(_)
            | Reply::Host(_)
            | Reply::TakeDescriptor { .. }
            | Reply::Narrow { .. } => {
                return Err("the kernel asked a compartment's thread to pass a call".into())
            }
            Reply::End => return Ok(None),
            Reply::Exit(status) => return Ok(Some(status)),
        }
        request = match thread.run()? {
            Exit::Syscall => {
                let registers = thread.get(&x86_64::SYSCALL)?;
                Request::Syscall(Call {
                    number: registers[0],
                    arguments: std::array::from_fn(|index| registers[index + 1]),
                    next: registers[7],
                })
            }
            Exit::Memory {
                address,
                write,
                execute,
            } => Request::Memory {
                address,
                write,
                execute,
            },
            Exit::Fault { vector: 1 } => Request::Debug {
                status: thread.debug_status(),
            },
            Exit::Fault { vector } => Request::Fault { vector },
            Exit::Stopped => Request::Stopped,
            Exit::Broken { reason } => {
                return Err(
                    format!("the hypervisor cannot run the thread (reason {reason})").into(),
                )
            }
        };
    }
}

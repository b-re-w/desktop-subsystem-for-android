//! A guest thread's calls on a host with no compartment: the host process's own code catches
//! each call the host's kernel does not carry out itself ([`crate::pass`]), hands it to the
//! guest's kernel over the thread's channel, and does what the kernel answers, all on the guest
//! thread itself. Nothing here decides anything about the guest: the kernel does.
//!
//! [`carry_out`] is that exchange, whatever the host. What it needs of the thread and its process
//! is a [`Thread`]: the host's own way of reaching the thread's registers and its memory.
//!
//! On Linux, `trap.linux.rs` catches the calls as SIGSYS and runs this from the signal's handler.

#[cfg(target_os = "linux")]
#[path = "trap.linux.rs"]
mod host;
#[cfg(target_os = "linux")]
pub use host::{
    allow_descriptors, enter, files_most, guests_from, host_socket, kick_signal, prepare, Memory,
    Process, Setup, SIGNAL_STACK,
};

use crate::channel::{Call, Channel, Frame, Reply, Request, Socket};
use crate::pass::Narrowed;

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub use host::sve_length;

/// What the kernel's answers need of a guest thread that waits for them, and of its process.
pub trait Thread {
    /// Applies the changes the kernel queued for the process's address space, and lets go of
    /// what the thread handed the kernel with its last request (a socket, which the kernel has
    /// taken a descriptor of by now). `false` when the process cannot go on.
    fn before(&mut self) -> bool;
    /// The call ends with `result`, as the host's kernel returns it.
    fn set_result(&mut self, result: u64);
    /// The registers a thread's code can see, in the order of the processor's frame
    /// ([`crate::x86_64::FRAME`], [`crate::aarch64::FRAME`]).
    fn frame(&self) -> Frame;
    /// Runs on with exactly these registers.
    fn set_frame(&mut self, frame: &Frame);
    /// Makes `call` on the host, from the process's own code, and returns what the host's kernel
    /// returned: a value, or an error's number negated.
    fn host(&mut self, call: &Call) -> u64;
    /// Makes the futex call `call` on the host ([`Reply::Wait`]) and returns as [`Thread::host`]
    /// does, with EINTR when the kernel wanted the thread meanwhile.
    fn wait(&mut self, call: &Call, place: u64, until: [u64; 2]) -> u64;
    /// Takes the descriptor that comes next over the process's socket to the kernel's process
    /// and puts it at `number`, as [`Thread::host`] returns.
    fn take_descriptor(&mut self, number: u64) -> u64;
    /// Sends `narrowed` to the kernel from now on, on this thread or on every thread of the
    /// process, as [`Thread::host`] returns.
    fn narrow(&mut self, narrowed: &Narrowed, all_threads: bool) -> u64;
    /// Writes the thread's extended state into the kernel's memory at `at`, where `len` bytes
    /// are free. The area's length, 0 when it did not fit, and the parts it has (XCR0's bits).
    fn extended(&mut self, at: u64, len: u64) -> (u64, u64);
    /// Replaces the thread's extended state with the `len` bytes at `at` of the kernel's memory.
    fn set_extended(&mut self, at: u64, len: u64) -> bool;
    /// A futex's operation on the word at `address` of the process, and what it held before.
    fn word(&mut self, address: u64, op: u32, operand: u32, expected: u32) -> Option<u32>;
    /// The process runs another program: everything of its old address space goes, and its
    /// changes come from the queue in `changes_pages` pages from `changes_at` of the kernel's
    /// memory.
    fn renew(&mut self, changes_at: u64, changes_pages: u64) -> bool;
    /// A socket of the host's, made by this process, as its descriptor here.
    fn socket(&mut self, socket: Socket) -> Result<usize, i32>;
}

/// What the thread does once the kernel is done with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// It runs the guest's code on, with what the kernel set.
    Run,
    /// The thread ends; the process goes on.
    End,
    /// The process ends with this status.
    Exit(i32),
    /// It cannot go on: the kernel's process is gone, or asked what a thread cannot do.
    Lost(&'static str),
}

/// Tells the kernel `request` and does what it answers, until the thread may run its code again
/// or ends.
pub fn carry_out(channel: &Channel, thread: &mut dyn Thread, mut request: Request) -> After {
    loop {
        let Some(reply) = channel.request(request) else {
            return After::Lost("the guest's kernel is gone");
        };
        // Whatever comes next, the code must not run on an address space the kernel has
        // already changed.
        if !thread.before() {
            return After::Lost("the process's memory cannot follow the kernel");
        }
        request = match reply {
            Reply::Return(result) => {
                thread.set_result(result);
                return After::Run;
            }
            Reply::Resume => return After::Run,
            Reply::Apply => Request::Applied,
            Reply::WantFrame => Request::Frame(thread.frame()),
            Reply::SetFrame(frame) => {
                thread.set_frame(&frame);
                return After::Run;
            }
            Reply::WantExtended { at, len } => {
                let (len, features) = thread.extended(at, len);
                Request::Extended { len, features }
            }
            Reply::SetExtended { at, len } => Request::ExtendedSet {
                taken: thread.set_extended(at, len),
            },
            // A thread with no compartment reads and writes the pool itself.
            Reply::WantState | Reply::SetState { .. } => {
                return After::Lost("the kernel asked for the state of a compartment's thread")
            }
            // A program of the host cannot give its own threads the processor's debug registers:
            // the kernel's process gives them from outside.
            Reply::SetDebug(_) | Reply::SetDebugPairs(_) => Request::DebugSet { taken: false },
            // Nor its pointer authentication keys, which the host's kernel chooses for it.
            Reply::SetKeys { .. } => Request::KeysSet { taken: false },
            Reply::Renew {
                changes_at,
                changes_pages,
                ..
            } => {
                if !thread.renew(changes_at, changes_pages) {
                    return After::Lost("the process could not let go of its old program");
                }
                Request::Renewed
            }
            // Its process has no compartment to empty, and is made anew for each program.
            Reply::Empty => return After::Lost("the kernel asked for an empty process"),
            Reply::Word {
                address,
                op,
                operand,
                expected,
            } => Request::Word(thread.word(address, op, operand, expected)),
            Reply::Socket(socket) => Request::Socket(thread.socket(socket)),
            Reply::Pass(call) => {
                let result = thread.host(&call);
                thread.set_result(result);
                return After::Run;
            }
            Reply::Host(call) => Request::Done(thread.host(&call)),
            Reply::Wait { call, place, until } => Request::Done(thread.wait(&call, place, until)),
            Reply::TakeDescriptor { number } => Request::Done(thread.take_descriptor(number)),
            Reply::Narrow {
                calls,
                all,
                monotonic,
                all_threads,
            } => {
                let mut narrowed = Narrowed::from_words(calls, all);
                if monotonic {
                    narrowed.add_monotonic();
                }
                Request::Done(thread.narrow(&narrowed, all_threads))
            }
            // Threads start, and names, proxies and what the process holds are answered, through the
            // process's control channel, never through a thread's own.
            Reply::Spawn(_)
            | Reply::Names(_)
            | Reply::Proxy(_)
            | Reply::Files(_)
            | Reply::LetGo(_)
            | Reply::Release(_)
            // Nor has it a compartment that the kernel's code could be in.
            | Reply::Enter { .. }
            | Reply::GoOutside => {
                return After::Lost("the kernel asked a thread what only the process does")
            }
            Reply::End => return After::End,
            Reply::Exit(status) => return After::Exit(status),
        };
    }
}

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
    enter, kick_signal, live, own_descriptors, prepare, registers_at, Process, Setup, CODE_AT,
    SIGNAL_STACK, STATE_IN_PLACE,
};

use crate::channel::{Call, Channel, Frame, Reply, Request, STANDS};
use crate::pass::Narrowed;

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub use host::sve_length;

/// What the kernel's answers need of a guest thread that waits for them. What they need of its
/// process, its memory, its descriptors and its other threads, the kernel's process has done
/// otherwise: a guest thread may do nothing of that.
pub trait Thread {
    /// The call ends with `result`, as the host's kernel returns it.
    fn set_result(&mut self, result: u64);
    /// Where the registers that the thread's code sees are in the process while the thread waits: the
    /// kernel's process reads them there, and asks the thread nothing ([`Channel::stands_at`]).
    fn stands(&self) -> [u64; STANDS];
    /// Runs on with exactly these registers, in the order of the processor's frame
    /// ([`crate::x86_64::FRAME`], [`crate::aarch64::FRAME`]).
    fn set_frame(&mut self, frame: &Frame);
    /// Makes `call` on the host, from the process's own code, and returns what the host's kernel
    /// returned: a value, or an error's number negated.
    fn host(&mut self, call: &Call) -> u64;
    /// Makes the futex call `call` on the host ([`Reply::Wait`]) and returns as [`Thread::host`]
    /// does, with EINTR when the kernel wanted the thread meanwhile.
    fn wait(&mut self, call: &Call, place: u64, until: [u64; 2]) -> u64;
    /// Sends `narrowed` to the kernel from now on, on this thread, as [`Thread::host`] returns.
    fn narrow(&mut self, narrowed: &Narrowed) -> u64;
    /// Does `op` at the word at `address` of the program ([`Reply::Word`]), which the kernel's process
    /// keeps there until it has the answer.
    fn word(&mut self, address: u64, op: u32, operand: u32, expected: u32) -> Option<u32>;
    /// Where the thread's extended state is in the process until the next reply, its length, 0 when
    /// there is none, and the parts it has (XCR0's bits).
    fn extended(&mut self) -> (u64, u64, u64);
    /// Replaces the thread's extended state with the `len` bytes that were written at `at`, where
    /// [`Thread::extended`] said it is.
    fn set_extended(&mut self, at: u64, len: u64) -> bool;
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
        channel.stands_at(thread.stands());
        let Some(reply) = channel.request(request) else {
            return After::Lost("the guest's kernel is gone");
        };
        request = match reply {
            Reply::Return(result) => {
                thread.set_result(result);
                return After::Run;
            }
            Reply::Resume => return After::Run,

            Reply::SetFrame(frame) => {
                thread.set_frame(&frame);
                return After::Run;
            }
            Reply::WantExtended { .. } => {
                let (at, len, features) = thread.extended();
                Request::Extended { at, len, features }
            }
            Reply::SetExtended { at, len } => Request::ExtendedSet {
                taken: thread.set_extended(at, len),
            },
            // A program of the host cannot give its own threads the processor's debug registers:
            // the kernel's process gives them from outside.
            Reply::SetDebug(_) | Reply::SetDebugPairs(_) => Request::DebugSet { taken: false },
            // Nor its pointer authentication keys, which the host's kernel chooses for it.
            Reply::SetKeys { .. } => Request::KeysSet { taken: false },
            Reply::Pass(call) => {
                let result = thread.host(&call);
                thread.set_result(result);
                return After::Run;
            }
            Reply::Host(call) => Request::Done(thread.host(&call)),
            Reply::Wait { call, place, until } => Request::Done(thread.wait(&call, place, until)),
            Reply::Narrow {
                calls,
                all,
                monotonic,
            } => {
                let mut narrowed = Narrowed::from_words(calls, all);
                if monotonic {
                    narrowed.add_monotonic();
                }
                Request::Done(thread.narrow(&narrowed))
            }
            Reply::Word {
                address,
                op,
                operand,
                expected,
            } => Request::Word(thread.word(address, op, operand, expected)),
            // The kernel's process does these itself on a host with no compartment, or has a thread
            // do them that runs none of the guest's code.
            Reply::WantFrame
            | Reply::Apply
            | Reply::Renew { .. }
            | Reply::Socket(_)
            | Reply::Spawn(_)
            | Reply::Names(_)
            | Reply::Proxy(_) => {
                return After::Lost("the kernel asked a thread what only the process does")
            }
            Reply::End => return After::End,
            Reply::Exit(status) => return After::Exit(status),
        };
    }
}

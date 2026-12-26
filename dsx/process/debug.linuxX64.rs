//! The debug registers of x86-64 as Linux gives them to who traces a thread: DR0 to DR7 as words of
//! its `struct user`.

use super::{trace, Ask, Words};
use dsx_syscall::channel::{Frame, Request};
use std::io::{Error, Result};

/// The words: DR0 to DR3, then DR7.
const CONTROL: usize = 4;
/// DR6's bits for the four breakpoints and for one instruction run.
const STATUS: u64 = 0x400f;

fn place(register: usize) -> usize {
    std::mem::offset_of!(libc::user, u_debugreg) + register * 8
}

fn poke(thread: u32, register: usize, value: u64) -> Result<()> {
    trace(
        libc::PTRACE_POKEUSER as _,
        thread,
        place(register),
        value as usize,
    )
}

fn peek(thread: u32, register: usize) -> Result<u64> {
    // The word is what the call returns, so only the error number tells a failure.
    // SAFETY: the C library's own place of the calling thread, and a request with no pointer.
    let word = unsafe {
        *libc::__errno_location() = 0;
        libc::ptrace(
            libc::PTRACE_PEEKUSER,
            thread as libc::pid_t,
            place(register),
            0,
        )
    };
    let why = Error::last_os_error();
    if word == -1 && why.raw_os_error() != Some(0) {
        return Err(why);
    }
    Ok(word as u64)
}

pub(super) fn asked(thread: u32, ask: &Ask) -> Result<u64> {
    match ask {
        // Written, so the host's kernel says whether it takes them.
        Ask::Count => poke(thread, 7, 0).map(|()| 4 | 4 << 32),
        Ask::Status => Ok(peek(thread, 6)? & STATUS),
        Ask::Set(words) => {
            // Off first: the host's kernel looks at an address with the kind it has then.
            poke(thread, 7, 0)?;
            let set = (0..CONTROL)
                .filter(|slot| words[CONTROL] >> (slot * 2) & 3 != 0)
                .try_for_each(|slot| poke(thread, slot, words[slot]))
                .and_then(|()| poke(thread, 7, words[CONTROL]));
            if let Err(why) = set {
                let _ = poke(thread, 7, 0);
                return Err(why);
            }
            Ok(0)
        }
    }
}

/// What the guest's kernel hears of `request`, which the thread made with the registers `_words`:
/// a debug exception with which breakpoints it met, which a signal does not say and `status`,
/// which asks the host, does.
pub(crate) fn met(
    request: Request,
    _words: &Words,
    status: impl FnOnce() -> Option<u64>,
) -> Request {
    match request {
        Request::Debug { status: told } => Request::Debug {
            status: status().unwrap_or(told),
        },
        other => other,
    }
}

/// The processor steps the code where it is, and meets each breakpoint itself.
pub(crate) fn stands_at(_words: &Words, _frame: &Frame) -> Option<Request> {
    None
}

/// The registers that watch the eight bytes at `address` for writes.
#[cfg(test)]
pub(crate) fn watch(address: u64) -> Words {
    // DR7: the first one on, for writes (1) of eight bytes (2).
    [address, 0, 0, 0, 1 | 1 << 16 | 2 << 18]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_debug_exception_says_which_breakpoint_the_host_says_was_met() {
        let words = [0x1000, 0x2000, 0, 0, 0b101];
        let told = met(Request::Debug { status: 0 }, &words, || Some(0b10));
        assert_eq!(told, Request::Debug { status: 0b10 });
        // A host that does not say leaves what the signal said, and other requests are not asked of.
        let step = Request::Debug { status: 0x4000 };
        assert_eq!(
            met(step, &words, || None),
            Request::Debug { status: 0x4000 }
        );
        let other = met(Request::Stopped, &words, || panic!("asked"));
        assert_eq!(other, Request::Stopped);
    }
}

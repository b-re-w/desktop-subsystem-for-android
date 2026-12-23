//! The debug registers of ARM64 as Linux gives them to who traces a thread: its breakpoints
//! (`NT_ARM_HW_BREAK`) and its watchpoints (`NT_ARM_HW_WATCH`), each a value and a control register.

use super::{trace, Ask, Words};
use dsx_syscall::aarch64::{FRAME_PC, FRAME_PSTATE};
use dsx_syscall::channel::{Frame, Request};
use std::io::{Error, Result};

const BREAKPOINTS: usize = 0x402;
const WATCHPOINTS: usize = 0x403;
/// The most of each there are, and the words of the breakpoints, before the watchpoints'.
const MOST: usize = 16;
const WORDS: usize = MOST * 2;

/// `struct user_hwdebug_state`: how many there are in the lowest byte of `info`.
#[repr(C)]
#[derive(Clone, Copy)]
struct State {
    info: u32,
    pad: u32,
    slots: [Slot; MOST],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Slot {
    address: u64,
    control: u32,
    pad: u32,
}

const OFF: Slot = Slot {
    address: 0,
    control: 0,
    pad: 0,
};
const HEAD: usize = 8;

fn read(thread: u32, kind: usize) -> Result<State> {
    let mut state = State {
        info: 0,
        pad: 0,
        slots: [OFF; MOST],
    };
    let mut room = libc::iovec {
        iov_base: std::ptr::from_mut(&mut state).cast(),
        iov_len: std::mem::size_of::<State>(),
    };
    let room = std::ptr::from_mut(&mut room) as usize;
    trace(libc::PTRACE_GETREGSET as _, thread, kind, room)?;
    Ok(state)
}

fn write(thread: u32, kind: usize, state: &State, slots: usize) -> Result<()> {
    let mut room = libc::iovec {
        iov_base: std::ptr::from_ref(state).cast_mut().cast(),
        iov_len: HEAD + slots * std::mem::size_of::<Slot>(),
    };
    let room = std::ptr::from_mut(&mut room) as usize;
    trace(libc::PTRACE_SETREGSET as _, thread, kind, room)
}

/// The thread's of one kind are those of `words`, a value and a control register each. The host's
/// kernel makes one ready for each it is told of, so it is told of none past the last that is on
/// or was.
fn set(thread: u32, kind: usize, words: &[u64]) -> Result<()> {
    let mut state = read(thread, kind)?;
    let count = ((state.info & 0xff) as usize).min(MOST);
    let mut wanted = [OFF; MOST];
    for (slot, pair) in wanted.iter_mut().zip(words.chunks_exact(2)) {
        if pair[1] & 1 != 0 {
            (slot.address, slot.control) = (pair[0], pair[1] as u32);
        }
    }
    let last = |slots: &[Slot]| slots.iter().rposition(|slot| slot.control & 1 != 0);
    let on = last(&wanted).map_or(0, |last| last + 1);
    let was = last(&state.slots).map_or(0, |last| last + 1);
    if on > count {
        return Err(Error::from_raw_os_error(libc::ENOSPC));
    }
    // Off first: the host's kernel looks at an address with the bytes it has then.
    if was > 0 {
        state.slots = [OFF; MOST];
        write(thread, kind, &state, was)?;
    }
    if on > 0 {
        state.slots = wanted;
        write(thread, kind, &state, on)?;
    }
    Ok(())
}

pub(super) fn asked(thread: u32, ask: &Ask) -> Result<u64> {
    match ask {
        Ask::Count => {
            let of = |kind| read(thread, kind).map(|state| u64::from(state.info & 0xff));
            Ok(of(BREAKPOINTS)? | of(WATCHPOINTS)? << 32)
        }
        // The signal itself says where: nothing is kept.
        Ask::Status => Err(Error::from_raw_os_error(libc::EOPNOTSUPP)),
        Ask::Set(words) => {
            let (breakpoints, watchpoints) = words.split_at(WORDS);
            let set_both = set(thread, BREAKPOINTS, breakpoints)
                .and_then(|()| set(thread, WATCHPOINTS, watchpoints));
            if let Err(why) = set_both {
                let _ = set(thread, BREAKPOINTS, &[0; WORDS]);
                let _ = set(thread, WATCHPOINTS, &[0; WORDS]);
                return Err(why);
            }
            Ok(0)
        }
    }
}

/// The classes of an exception for a breakpoint and for a watchpoint, in a syndrome.
const BREAKPOINT: u64 = 0x30 << 26;
const WATCHPOINT: u64 = 0x34 << 26;
const CLASS: u64 = 0x3f << 26;

fn breaks_at(words: &Words, address: u64) -> bool {
    let mut breakpoints = words[..WORDS].chunks_exact(2);
    breakpoints.any(|pair| pair[1] & 1 != 0 && pair[0] == address & !3)
}

/// The breakpoint a thread that is to run one instruction stands at. The processor tells of it
/// before it steps, and the process runs a single instruction elsewhere, where none is.
pub(crate) fn stands_at(words: &Words, frame: &Frame) -> Option<Request> {
    /// PSTATE.SS: the kernel asks for one instruction.
    const STEP: u64 = 1 << 21;
    /// A 32 bit instruction, and a debug exception's status.
    const DEBUG: u64 = 1 << 25 | 0x22;
    let address = frame[FRAME_PC];
    (frame[FRAME_PSTATE] & STEP != 0 && breaks_at(words, address)).then_some(Request::Exception {
        syndrome: BREAKPOINT | DEBUG,
        address,
    })
}

/// What the guest's kernel hears of `request`, which the thread made with the registers `words`. A
/// signal has one address, which is the code's for a breakpoint. A watchpoint on the very
/// instruction that reads it has the same, and is told from it by the registers.
pub(crate) fn met(
    request: Request,
    words: &Words,
    _status: impl FnOnce() -> Option<u64>,
) -> Request {
    match request {
        Request::Exception { syndrome, address } if syndrome & CLASS == BREAKPOINT => {
            let class = if breaks_at(words, address) {
                BREAKPOINT
            } else {
                WATCHPOINT
            };
            Request::Exception {
                syndrome: syndrome & !CLASS | class,
                address,
            }
        }
        other => other,
    }
}

/// The registers that watch the eight bytes at `address` for writes.
#[cfg(test)]
pub(crate) fn watch(address: u64) -> Words {
    let mut words = [0; dsx_kernel::spaces::DEBUG_WORDS];
    // On, at EL0, stores, all eight bytes.
    words[WORDS] = address;
    words[WORDS + 1] = 1 | 2 << 1 | 2 << 3 | 0xff << 5;
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_trap_at_the_code_is_a_breakpoint_only_where_one_is() {
        let mut words = [0; dsx_kernel::spaces::DEBUG_WORDS];
        [words[2], words[3]] = [0x1000, 1 | 2 << 1 | 0xf << 5];
        let trap = |address| Request::Exception {
            syndrome: BREAKPOINT | 0x22,
            address,
        };
        assert_eq!(met(trap(0x1000), &words, || None), trap(0x1000));
        let watched = Request::Exception {
            syndrome: WATCHPOINT | 0x22,
            address: 0x2000,
        };
        assert_eq!(met(trap(0x2000), &words, || None), watched);
        assert_eq!(met(Request::Stopped, &words, || None), Request::Stopped);
        // A step from a breakpoint meets it, and one from elsewhere does not. Without a step the
        // code runs where it is.
        let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
        frame[FRAME_PC] = 0x1000;
        assert_eq!(stands_at(&words, &frame), None);
        frame[FRAME_PSTATE] = 1 << 21;
        let met = stands_at(&words, &frame);
        assert!(matches!(
            met,
            Some(Request::Exception {
                address: 0x1000,
                ..
            })
        ));
        frame[FRAME_PC] = 0x1004;
        assert_eq!(stands_at(&words, &frame), None);
    }
}

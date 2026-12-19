//! A guest thread's registers on an ARM64 processor: how the kernel's `struct pt_regs` and a
//! thread's frame in its compartment map to each other, and what the thread's exits and the
//! kernel's answers are in them. The rest of the kernel's side ([`crate::guests`]) and of the
//! guest process ([`crate::guest`]) is the same on every processor.
//!
//! The kernel's registers are x0 to x30, sp, pc, pstate, orig_x0 and syscallno, then TPIDR_EL0
//! and TPIDR2_EL0. orig_x0 and syscallno are the kernel's own to keep: the host never writes
//! them. A compartment gives its code no SME, so a thread has no TPIDR2_EL0 (its code cannot
//! reach it: SCTLR_EL1.EnTP2 is off) and it reads 0. TPIDRRO_EL0 is 0 for a 64-bit process, as
//! ARM64's Linux leaves it, so the frame gives the compartment 0 for it.

use dsx_kernel::spaces::{self, Left, Registers, DEBUG_WORDS, KEY_WORDS};
use dsx_syscall::aarch64::{self, Reg, FRAME as GUEST_FRAME};
use dsx_syscall::{Call, Compartment, Exit, Frame, Reply, Request, Thread};

/// Where each register of a guest thread's frame ([`aarch64::FRAME`]) is among the kernel's,
/// up to its thread pointer; TPIDRRO_EL0 has no place there.
const IN_KERNEL: [usize; aarch64::FRAME_TPIDRRO] = {
    let mut places = [0; aarch64::FRAME_TPIDRRO];
    let mut at = 0;
    while at < 31 {
        places[at] = at;
        at += 1;
    }
    places[aarch64::FRAME_SP] = spaces::SP;
    places[aarch64::FRAME_PC] = spaces::PC;
    places[aarch64::FRAME_PSTATE] = spaces::PSTATE;
    places[aarch64::FRAME_TPIDR] = spaces::TPIDR;
    places
};

/// The addresses a guest process has: what its compartment gives.
pub(crate) const ADDRESSES: (u64, u64) = (aarch64::USER_START, aarch64::USER_END);

/// Where a system call's result is among the kernel's registers: x0.
pub(crate) const RESULT: usize = 0;

pub(crate) fn to_frame(registers: &Registers) -> Box<Frame> {
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    for (word, &place) in frame.iter_mut().zip(&IN_KERNEL) {
        *word = registers[place];
    }
    Box::new(frame)
}

/// Writes every register of the frame among the kernel's, and TPIDR2_EL0, which the thread does
/// not have. orig_x0 and syscallno stay as the kernel keeps them.
pub(crate) fn from_frame(frame: &Frame, registers: &mut Registers) {
    for (&word, &place) in frame.iter().zip(&IN_KERNEL) {
        registers[place] = word;
    }
    registers[spaces::TPIDR2] = 0;
}

/// Writes the system call the thread left for where the kernel reads it: its number in x8, its
/// arguments in x0 to x5, and where the thread goes on in pc. orig_x0 and syscallno are the
/// kernel's, which it fills from these.
pub(crate) fn take_call(call: &Call, registers: &mut Registers) {
    registers[spaces::NUMBER] = call.number;
    for (&place, argument) in spaces::ARGUMENTS.iter().zip(call.arguments) {
        registers[place] = argument;
    }
    registers[spaces::PC] = call.next;
}

/// What the processor's exception that `request` tells is for the kernel. `None` for a request
/// that is not one.
pub(crate) fn exception(request: &Request) -> Option<Left> {
    match *request {
        Request::Exception { syndrome, address } => Some(Left::Fault { syndrome, address }),
        _ => None,
    }
}

/// What gives a thread the kernel's debug registers.
pub(crate) fn debug_reply(registers: [u64; DEBUG_WORDS]) -> Reply {
    Reply::SetDebugPairs(registers)
}

/// What gives a thread the kernel's pointer authentication keys, and turns on those `enabled`
/// names.
pub(crate) fn keys_reply(keys: [u64; KEY_WORDS], enabled: u64) -> Option<Reply> {
    Some(Reply::SetKeys { keys, enabled })
}

/// Gives the thread the kernel's pointer authentication keys. `false`, with the thread as it
/// was, when its processor has none.
pub(crate) fn set_keys(thread: &Thread, keys: &[u64; KEY_WORDS], enabled: u64) -> bool {
    thread.set_keys(keys, enabled).unwrap_or(false)
}

/// The length in bytes of the SVE vector registers every guest thread has: 0 where the
/// hypervisor gives them no SVE, or cannot say.
pub(crate) fn vector_length() -> u64 {
    Compartment::vector_length()
        .ok()
        .flatten()
        .map_or(0, u64::from)
}

/// A thread that starts with no registers, which the kernel gives it.
pub(crate) const START: u64 = aarch64::USER_START;

/// Has the thread go on with `result` as its system call's.
pub(crate) fn set_result(thread: &Thread, result: u64) -> Result<(), dsx_syscall::Error> {
    thread.set(&[(Reg::X0, result)])
}

/// The thread's frame, for the kernel.
pub(crate) fn frame(thread: &Thread) -> Result<Frame, dsx_syscall::Error> {
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    frame[..GUEST_FRAME.len()].copy_from_slice(&thread.frame()?);
    Ok(frame)
}

/// Has the thread go on with exactly the kernel's frame.
pub(crate) fn set_frame(thread: &mut Thread, frame: &Frame) -> Result<(), dsx_syscall::Error> {
    let mut registers = [0; GUEST_FRAME.len()];
    registers.copy_from_slice(&frame[..GUEST_FRAME.len()]);
    registers[aarch64::FRAME_TPIDRRO] = 0;
    thread.set_frame(&registers)
}

/// The parts the thread's extended state has: an ARM64 thread's records say it themselves.
pub(crate) fn features(_thread: &Thread) -> u64 {
    0
}

/// Gives the thread an x86-64 kernel's debug registers, which this processor has none of.
pub(crate) fn set_debug(_thread: &Thread, _registers: [u64; 5]) -> bool {
    false
}

/// Gives the thread the kernel's breakpoints and watchpoints. `false`, with the thread as it
/// was, when its processor refuses them.
pub(crate) fn set_debug_pairs(thread: &Thread, pairs: &[u64; 64]) -> bool {
    thread.set_debug_pairs(pairs).unwrap_or(false)
}

/// What the thread tells the kernel for why it left its compartment. An error when the
/// hypervisor cannot run the thread any more.
pub(crate) fn request(thread: &Thread, exit: Exit) -> Result<Request, Box<dyn std::error::Error>> {
    Ok(match exit {
        Exit::Syscall => {
            let registers = thread.get(&aarch64::SYSCALL)?;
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
        Exit::Fault { syndrome, address } => Request::Exception { syndrome, address },
        Exit::Stopped => Request::Stopped,
        Exit::Broken { reason } => {
            return Err(format!("the hypervisor cannot run the thread (reason {reason})").into())
        }
    })
}

const _: () = assert!(aarch64::USER_START % dsx_memory::PAGE == 0);
const _: () = assert!(aarch64::USER_END % dsx_memory::PAGE == 0);
const _: () = assert!(GUEST_FRAME.len() <= dsx_syscall::channel::FRAME);

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered() -> Registers {
        std::array::from_fn(|at| 0x1000 + at as u64)
    }

    #[test]
    fn fr48_a_threads_frame_is_the_kernels_registers_and_its_thread_pointer() {
        let kernel = numbered();
        let frame = to_frame(&kernel);
        for at in 0..31 {
            assert_eq!(frame[at], kernel[at]);
        }
        assert_eq!(frame[aarch64::FRAME_SP], kernel[spaces::SP]);
        assert_eq!(frame[aarch64::FRAME_PC], kernel[spaces::PC]);
        assert_eq!(frame[aarch64::FRAME_PSTATE], kernel[spaces::PSTATE]);
        assert_eq!(frame[aarch64::FRAME_TPIDR], kernel[spaces::TPIDR]);
        // TPIDRRO_EL0 is 0 for a 64-bit process.
        assert_eq!(frame[aarch64::FRAME_TPIDRRO], 0);

        let mut back = [0; spaces::REGISTERS];
        back[spaces::ORIG_X0] = 7;
        back[spaces::SYSCALLNO] = 8;
        back[spaces::TPIDR2] = 9;
        from_frame(&frame, &mut back);
        for at in 0..spaces::ORIG_X0 {
            assert_eq!(back[at], kernel[at]);
        }
        assert_eq!(back[spaces::TPIDR], kernel[spaces::TPIDR]);
        // The kernel's own words stay as it keeps them, and the thread has no TPIDR2_EL0.
        assert_eq!((back[spaces::ORIG_X0], back[spaces::SYSCALLNO]), (7, 8));
        assert_eq!(back[spaces::TPIDR2], 0);
    }

    #[test]
    fn fr48_a_system_call_writes_x0_to_x5_x8_and_pc_alone() {
        let before = numbered();
        let mut registers = before;
        let call = Call {
            number: 0xDD,
            arguments: [10, 11, 12, 13, 14, 15],
            next: 0x40_0004,
        };
        take_call(&call, &mut registers);
        assert_eq!(registers[..6], [10, 11, 12, 13, 14, 15]);
        assert_eq!(registers[8], 0xDD);
        assert_eq!(registers[spaces::PC], 0x40_0004);
        for at in (6..spaces::REGISTERS).filter(|&at| at != 8 && at != spaces::PC) {
            assert_eq!(registers[at], before[at], "register {at} changed");
        }
    }

    #[test]
    fn fr48_an_exception_reaches_the_kernel_with_its_syndrome_and_address() {
        let request = Request::Exception {
            syndrome: 0x9200_0047,
            address: 0x1234,
        };
        assert_eq!(
            exception(&request),
            Some(Left::Fault {
                syndrome: 0x9200_0047,
                address: 0x1234
            })
        );
        assert_eq!(exception(&Request::Stopped), None);
        let Reply::SetDebugPairs(pairs) = debug_reply([3; DEBUG_WORDS]) else {
            panic!("the debug pairs go as an ARM64 kernel's");
        };
        assert_eq!(pairs, [3; DEBUG_WORDS]);
        let keys = std::array::from_fn(|at| 0x10 + at as u64);
        assert_eq!(
            keys_reply(keys, 0b1011),
            Some(Reply::SetKeys {
                keys,
                enabled: 0b1011
            })
        );
    }
}

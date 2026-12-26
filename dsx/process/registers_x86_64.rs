//! A guest thread's registers on an x86-64 processor: how the kernel's `struct pt_regs` and a
//! thread's frame in its compartment map to each other, and what the thread's exits and the
//! kernel's answers are in them. The rest of the kernel's side ([`crate::guests`]) and of the
//! guest process ([`crate::guest`]) is the same on every processor.

use dsx_kernel::spaces::{self, Left, Registers, DEBUG_WORDS, KEY_WORDS};
use dsx_syscall::x86_64::{self, FRAME as GUEST_FRAME};
use dsx_syscall::{Call, Frame, Reply, Request};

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

/// The addresses a guest process has: what its compartment gives, and what Linux gives a program
/// that asks for no more.
pub(crate) fn addresses() -> (u64, u64) {
    (x86_64::USER_START, x86_64::USER_END)
}

/// Where a system call's result is among the kernel's registers.
pub(crate) const RESULT: usize = spaces::AX;

pub(crate) fn to_frame(registers: &Registers) -> Box<Frame> {
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    for (word, &place) in frame.iter_mut().zip(&IN_KERNEL) {
        *word = registers[place];
    }
    Box::new(frame)
}

pub(crate) fn from_frame(frame: &Frame, registers: &mut Registers) {
    for (&word, &place) in frame.iter().zip(&IN_KERNEL) {
        registers[place] = word;
    }
}

/// Writes the system call the thread left for where the kernel reads it: its number at
/// `orig_ax`, its arguments, and where the thread goes on.
pub(crate) fn take_call(call: &Call, registers: &mut Registers) {
    registers[spaces::ORIG_AX] = call.number;
    for (&place, argument) in spaces::ARGUMENTS.iter().zip(call.arguments) {
        registers[place] = argument;
    }
    registers[spaces::IP] = call.next;
}

/// What the processor's exception that `request` tells is for the kernel. `None` for a request
/// that is not one.
pub(crate) fn exception(request: &Request) -> Option<Left> {
    match *request {
        Request::Fault { vector } => Some(Left::Fault {
            vector: vector.into(),
        }),
        Request::Debug { status } => Some(Left::Debug { status }),
        _ => None,
    }
}

/// Whether any breakpoint of these debug registers is on.
pub(crate) fn debug_any(registers: &[u64; DEBUG_WORDS]) -> bool {
    registers[DEBUG_WORDS - 1] & 0xff != 0
}

/// What gives a thread the kernel's debug registers.
pub(crate) fn debug_reply(registers: [u64; DEBUG_WORDS]) -> Reply {
    Reply::SetDebug(registers)
}

/// An x86-64 processor has no pointer authentication: nothing gives a thread keys.
pub(crate) fn keys_reply(_keys: [u64; KEY_WORDS], _enabled: u64) -> Option<Reply> {
    None
}

/// An x86-64 processor has no SVE.
pub(crate) fn vector_length() -> u64 {
    0
}

/// The call a thread makes on the host for its calls there to take tagged addresses, or not: an
/// x86-64 thread asks for none here.
pub(crate) fn tagged_call(_on: bool) -> Option<dsx_syscall::Call> {
    None
}

/// What a compartment's thread has of these registers.
#[cfg(windows)]
#[path = "registers_x86_64.mingw.rs"]
mod compartment;
#[cfg(windows)]
pub(crate) use compartment::*;
#[cfg(target_os = "linux")]
#[path = "registers.linuxX64.rs"]
mod host;
#[cfg(target_os = "linux")]
pub(crate) use host::*;

const _: () = assert!(x86_64::USER_START % dsx_memory::PAGE == 0);
const _: () = assert!(x86_64::USER_END % dsx_memory::PAGE == 0);

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn fr48_a_frame_carries_every_register_of_the_kernel_it_names_and_back() {
        let registers: Registers = std::array::from_fn(|place| 0x100 + place as u64);
        let frame = to_frame(&registers);
        for (word, &place) in frame.iter().zip(&IN_KERNEL) {
            assert_eq!(*word, registers[place]);
        }
        assert!(frame[IN_KERNEL.len()..].iter().all(|&word| word == 0));

        let mut back: Registers = [0; spaces::REGISTERS];
        from_frame(&frame, &mut back);
        for place in 0..spaces::REGISTERS {
            // The kernel says these itself: a guest thread's frame has none of them.
            let kernels = [spaces::ORIG_AX, spaces::CS, spaces::SS].contains(&place);
            assert_eq!(back[place], if kernels { 0 } else { registers[place] });
        }
        let named: BTreeSet<usize> = IN_KERNEL.iter().copied().collect();
        assert_eq!(named.len(), IN_KERNEL.len(), "a register is named twice");
    }
}

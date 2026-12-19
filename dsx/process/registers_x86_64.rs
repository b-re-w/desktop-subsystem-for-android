//! A guest thread's registers on an x86-64 processor: how the kernel's `struct pt_regs` and a
//! thread's frame in its compartment map to each other, and what the thread's exits and the
//! kernel's answers are in them. The rest of the kernel's side ([`crate::guests`]) and of the
//! guest process ([`crate::guest`]) is the same on every processor.

use dsx_kernel::spaces::{self, Left, Registers, DEBUG_WORDS};
use dsx_syscall::x86_64::{self, Reg, Value, FRAME as GUEST_FRAME};
use dsx_syscall::{Call, Exit, Frame, Reply, Request, Thread};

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

/// The addresses a guest process has: what its compartment gives.
pub(crate) const ADDRESSES: (u64, u64) = (x86_64::USER_START, x86_64::USER_END);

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

/// What gives a thread the kernel's debug registers.
pub(crate) fn debug_reply(registers: [u64; DEBUG_WORDS]) -> Reply {
    Reply::SetDebug(registers)
}

/// A thread that starts with no registers, which the kernel gives it.
pub(crate) const START: u64 = x86_64::USER_START;

/// Has the thread go on with `result` as its system call's.
pub(crate) fn set_result(thread: &Thread, result: u64) -> Result<(), dsx_syscall::Error> {
    thread.set(&[(Reg::Rax, Value::Word(result))])
}

/// The thread's frame, for the kernel.
pub(crate) fn frame(thread: &Thread) -> Result<Box<Frame>, dsx_syscall::Error> {
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    frame[..GUEST_FRAME.len()].copy_from_slice(&thread.frame()?);
    Ok(Box::new(frame))
}

/// Has the thread go on with exactly the kernel's frame.
pub(crate) fn set_frame(thread: &mut Thread, frame: &Frame) -> Result<(), dsx_syscall::Error> {
    let mut registers = [0; GUEST_FRAME.len()];
    registers.copy_from_slice(&frame[..GUEST_FRAME.len()]);
    thread.set_frame(&registers)
}

/// The parts the thread's extended state has, as the bits of XCR0.
pub(crate) fn features(thread: &Thread) -> u64 {
    thread.features()
}

/// Gives the thread DR0 to DR3 and DR7. `false`, with the thread as it was, when its processor
/// refuses them.
pub(crate) fn set_debug(thread: &Thread, registers: [u64; 5]) -> bool {
    thread.set_debug(registers).unwrap_or(false)
}

/// Gives the thread an ARM64 kernel's debug registers, which this processor has none of.
pub(crate) fn set_debug_pairs(_thread: &Thread, _pairs: &[u64; 64]) -> bool {
    false
}

/// What the thread tells the kernel for why it left its compartment. An error when the
/// hypervisor cannot run the thread any more.
pub(crate) fn request(thread: &Thread, exit: Exit) -> Result<Request, Box<dyn std::error::Error>> {
    Ok(match exit {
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
            return Err(format!("the hypervisor cannot run the thread (reason {reason})").into())
        }
    })
}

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

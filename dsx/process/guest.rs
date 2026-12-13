//! What runs inside the host process of a guest process.
//!
//! One loop per guest thread: run the code in the compartment until it needs the kernel, tell
//! the kernel's process why it stopped, do what the kernel answers, and run again. Nothing
//! here decides anything about the guest; the kernel does.

use crate::Start;
use dsx_memory::{AddressSpace, Changes, Pool};
use dsx_syscall::x86_64::{self, Reg, Value};
use dsx_syscall::{Call, Channel, Compartment, Exit, Frame, Reply, Request, SyscallTrap};
use std::sync::Arc;

/// The status of a guest process whose host process could not run it: the kernel's process
/// is gone, or the host refused something the process cannot run without.
pub const FAILED: i32 = 125;

/// The whole life of a guest process's host process, from the arguments the kernel's process
/// started it with to the status it ends with.
pub fn main(arguments: impl Iterator<Item = String>) -> i32 {
    let Some(start) = Start::from_arguments(arguments) else {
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

fn run(start: Start) -> Result<i32, Box<dyn std::error::Error>> {
    // SAFETY: the kernel's process made these handles for this process alone, which inherited
    // them, and nothing else here uses them.
    let (pool, channel) = unsafe {
        (
            Arc::new(Pool::open(start.pool, start.pool_len)?),
            Channel::open(start.channel, Channel::SPIN)?,
        )
    };
    let changes = Changes::new(pool.clone(), start.changes_at, start.changes_pages);
    let compartment = Compartment::new(SyscallTrap::Target)?;
    let mut space = AddressSpace::new(pool);
    let mut thread = compartment.thread(x86_64::USER_START, x86_64::USER_START)?;

    let mut request = Request::Start;
    loop {
        // The kernel's process is gone: there is nothing this process can do alone.
        let Some(reply) = channel.request(request) else {
            return Ok(FAILED);
        };
        // Whatever comes next, the code must not run on an address space the kernel has
        // already changed.
        space.apply(&compartment, &changes.take())?;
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
            Reply::Exit(status) => return Ok(status),
        }
        request = loop {
            match thread.run()? {
                Exit::Syscall => {
                    let registers = thread.get(&x86_64::SYSCALL)?;
                    break Request::Syscall(Call {
                        number: registers[0],
                        arguments: std::array::from_fn(|index| registers[index + 1]),
                    });
                }
                Exit::Memory {
                    address,
                    write,
                    execute,
                } => {
                    break Request::Memory {
                        address,
                        write,
                        execute,
                    }
                }
                Exit::Fault { vector } => break Request::Fault { vector },
                // Nothing here stops a thread yet, so the host did it for its own reasons:
                // the code runs on.
                Exit::Stopped => {}
                Exit::Broken { reason } => {
                    return Err(
                        format!("the hypervisor cannot run the thread (reason {reason})").into(),
                    )
                }
            }
        };
    }
}

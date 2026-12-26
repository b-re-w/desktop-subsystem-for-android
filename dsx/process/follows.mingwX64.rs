//! Whether a compartment on this computer follows what comes and goes at addresses that are attached to
//! it, on an x86-64 processor.
//!
//! The kernel's code in a program's compartment reaches the pieces of the kernel's memory that the
//! program's process has: one that comes is there at once, and one that the kernel freed is there no more
//! as soon as its view is taken away, before the memory is anything else. The host's documentation says
//! that the process's addresses are what is behind the compartment's memory, and promises neither. So it
//! is tried once in each kernel's process, before the first program's process is told where the kernel's
//! memory is.

use dsx_memory::{Access, Pool, PAGE, VIEW};
use dsx_syscall::door::Door;
use dsx_syscall::inside::Kernel;
use dsx_syscall::x86_64::{Reg, Value};
use dsx_syscall::{Compartment, Exit, Pages, Thread};
use std::sync::OnceLock;

/// Whether they do. The first caller finds it out, which takes a partition, and all others wait for it.
/// It says so when they do not.
///
/// The calling process has no compartment of its own.
pub fn compartments_follow() -> bool {
    static FOLLOW: OnceLock<bool> = OnceLock::new();
    *FOLLOW.get_or_init(|| match tries() {
        Ok(()) => true,
        Err(why) => {
            eprintln!(
                "the kernel's code runs in the kernel's process alone, because this computer's \
                 compartments do not follow their process's memory: {why}"
            );
            false
        }
    })
}

/// The pieces of the kernel's memory in the try: its code, its data, and one that comes and goes.
const CODE: u64 = 0;
const DATA: u64 = VIEW;
const COMES: u64 = 5 * VIEW;
const PROGRAM_AT: u64 = 0x40_0000;

fn tries() -> Result<(), Box<dyn std::error::Error>> {
    // The call's number is the address to read, and its result what is there.
    // mov rax, [rdi + 120]; mov rax, [rax]; mov [rdi + 80], rax; ret
    const READS: [u8; 12] = [
        0x48, 0x8B, 0x47, 0x78, 0x48, 0x8B, 0x00, 0x48, 0x89, 0x47, 0x50, 0xC3,
    ];
    let pool = Pool::create(64 * VIEW)?;
    for at in [CODE, DATA, COMES] {
        pool.commit(at, VIEW)?;
    }
    pool.write(CODE, &READS)?;
    let there = Pool::open(pool.len())?;
    let base = there.address(0);
    // syscall; ud2
    let program = [0x0F, 0x05, 0x0F, 0x0B];
    let mut text = Pages::new(program.len());
    text.bytes_mut()[..program.len()].copy_from_slice(&program);
    let kernel = Kernel {
        base: base as u64,
        len: pool.len(),
        code: CODE..CODE + PAGE,
        constants: 0..0,
        maps: None,
    };
    let Some(compartment) = Compartment::resting_with(kernel)? else {
        // Nor has one a place for the kernel's memory then.
        return Ok(());
    };
    let (memory, len) = (text.bytes_mut().as_mut_ptr(), text.len());
    // SAFETY: the pages outlive the compartment.
    unsafe { compartment.attach(PROGRAM_AT, memory, len, Access::READ_EXECUTE) }?;
    for at in [CODE, DATA] {
        pool.give_beside(&there, at)?;
        // SAFETY: the view of the pool outlives the compartment, and has all its addresses until then.
        unsafe { compartment.attach_kernel_around(at, base) }?;
    }
    if !compartment.has_kernel(COMES) {
        return Err("it refused addresses that have no memory yet".into());
    }
    let mut thread = compartment.thread(PROGRAM_AT, 0x60_0000)?;
    let data = base as u64 + DATA;
    thread.open(Door {
        stack: data + 0x2008,
        state: data + 0x3000,
        enter: base as u64 + CODE,
    })?;
    // Again and again at the same address, so that nothing of the last one may be left.
    for word in 0xD5C0_0001..=0xD5C0_0003_u64 {
        pool.write(COMES, &word.to_le_bytes())?;
        thread.set(&[
            (Reg::Rip, Value::Word(PROGRAM_AT)),
            (Reg::Rax, Value::Word(base as u64 + COMES)),
        ])?;
        leaves(&mut thread, "with nothing there", |exit| {
            exit == Exit::KernelMemory { from: COMES }
        })?;
        pool.give_beside(&there, COMES)?;
        leaves(&mut thread, "with a piece there", |exit| {
            matches!(exit, Exit::Fault { .. })
        })?;
        let read = thread.get(&[Reg::Rax])?[0];
        if read != word {
            return Err(format!("its code read {read:#x} where {word:#x} is").into());
        }
        there.take(COMES)?;
        // The memory is another one the next time.
        pool.give_back(COMES, VIEW)?;
        pool.commit(COMES, VIEW)?;
    }
    Ok(())
}

/// Runs `thread` until it leaves, and says so where that is not for the reason that is `right`.
fn leaves(
    thread: &mut Thread<'_>,
    when: &str,
    right: impl Fn(Exit) -> bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let exit = thread.run()?;
    match right(exit) {
        true => Ok(()),
        false => Err(format!("{when}, its code left with {exit:x?}").into()),
    }
}

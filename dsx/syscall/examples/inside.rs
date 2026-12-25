//! What a system call costs that kernel code in the compartment answers, against one that leaves
//! the compartment, measured on this computer. Run it in release mode:
//!
//!   cargo run --release -p dsx-syscall --example inside
//!
//! A program of a few instructions asks for its parent's number again and again, each way as often.
//! What answers inside is one store of a result, not the guest's kernel: the difference is the way
//! there and back alone. A call that leaves comes back at once here. In a guest process it still has
//! to reach the kernel's process, which this does not count (the example `cost` measures it).

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("this host has no kernel in a compartment to measure");
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    windows::main()
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows {
    use dsx_syscall::door::Door;
    use dsx_syscall::inside::{Kernel, PIECE};
    use dsx_syscall::x86_64::{Reg, Value};
    use dsx_syscall::{Access, Compartment, Exit, Pages, Thread};
    use std::time::Instant;

    const CALLS: u64 = 100_000;
    const ROUNDS: usize = 11;
    const CODE_AT: u64 = 0x40_0000;
    const DATA: u64 = 1 << 30;
    /// The answer, by which each round is checked.
    const PARENT: u64 = 0x1234;

    /// again: mov eax, 110; syscall; add r12, rax; dec rbx; jnz again; ud2
    const ASKS: &[u8] = &[
        0xB8, 110, 0, 0, 0, 0x0F, 0x05, 0x49, 0x01, 0xC4, 0x48, 0xFF, 0xCB, 0x75, 0xF1, 0x0F, 0x0B,
    ];
    /// mov qword [rdi + 80], PARENT; ret: the result is where the kernel has rax.
    const ANSWERS: &[u8] = &[0x48, 0xC7, 0x47, 0x50, 0x34, 0x12, 0, 0, 0xC3];
    /// The same with rcx changed too, as where a signal's handler begins and ends: the thread goes
    /// back with registers that a plain return does not give.
    const ANSWERS_WHOLE: &[u8] = &[
        0x48, 0xC7, 0x47, 0x50, 0x34, 0x12, 0, 0, 0x48, 0xC7, 0x47, 0x58, 7, 0, 0, 0, 0xC3,
    ];

    pub fn main() {
        if !Compartment::available() {
            eprintln!("this computer's hypervisor is off");
            return;
        }
        println!("{CALLS} calls a round, {ROUNDS} rounds; ns a call:  least  median    most");
        for (what, kernel) in [
            ("it leaves the compartment", None),
            ("answered in the compartment", Some(ANSWERS)),
            ("answered there, with other registers", Some(ANSWERS_WHOLE)),
        ] {
            let mut took = rounds(kernel);
            took.sort_by(f64::total_cmp);
            println!(
                "{what:<43} {:>7.0} {:>7.0} {:>7.0}",
                took[0],
                took[ROUNDS / 2],
                took[ROUNDS - 1]
            );
        }
    }

    /// What a call took in each round, in nanoseconds, answered by `code` inside or by the host.
    fn rounds(code: Option<&[u8]>) -> Vec<f64> {
        let kernel = Kernel {
            base: 0x12_3456_0000,
            len: 2 << 30,
            code: 0..PIECE,
            constants: PIECE..2 * PIECE,
            maps: None,
        };
        let mut pieces = [(); 2].map(|()| Pages::new(PIECE as usize));
        let code_or_none = code.unwrap_or(&[]);
        pieces[0].bytes_mut()[..code_or_none.len()].copy_from_slice(code_or_none);
        let mut text = Pages::new(ASKS.len());
        text.bytes_mut()[..ASKS.len()].copy_from_slice(ASKS);
        // The memory outlives the compartment, which is dropped first.
        let compartment = Compartment::resting_with(kernel.clone())
            .unwrap()
            .expect("a place for the kernel");
        // SAFETY: as above.
        unsafe {
            for (pages, from) in pieces.iter_mut().zip([0, DATA]) {
                let memory = pages.bytes_mut().as_mut_ptr();
                (compartment.attach_kernel(from, memory, PIECE as usize)).unwrap();
            }
            let (memory, len) = (text.bytes_mut().as_mut_ptr(), text.len());
            (compartment.attach(CODE_AT, memory, len, Access::READ_EXECUTE)).unwrap();
        }
        let mut thread = compartment.thread(CODE_AT, 0x60_0000).unwrap();
        if code.is_some() {
            let data = kernel.base + DATA;
            thread
                .open(Door {
                    stack: data + 0x2008,
                    state: data + 0x3000,
                    enter: kernel.base,
                })
                .unwrap();
        }
        // The first finds nothing in the processor's memory yet.
        round(&mut thread, code.is_some());
        (0..ROUNDS)
            .map(|_| round(&mut thread, code.is_some()))
            .collect()
    }

    fn round(thread: &mut Thread, inside: bool) -> f64 {
        thread
            .set(&[
                (Reg::Rip, Value::Word(CODE_AT)),
                (Reg::Rbx, Value::Word(CALLS)),
                (Reg::R12, Value::Word(0)),
            ])
            .unwrap();
        let mut left = 0;
        let start = Instant::now();
        let end = loop {
            match thread.run().unwrap() {
                Exit::Syscall => {
                    left += 1;
                    thread.set(&[(Reg::Rax, Value::Word(PARENT))]).unwrap();
                }
                other => break other,
            }
        };
        let took = start.elapsed();
        assert_eq!(end, Exit::Fault { vector: 6 });
        assert_eq!(left, if inside { 0 } else { CALLS });
        assert_eq!(thread.get(&[Reg::R12]).unwrap(), [CALLS * PARENT]);
        took.as_nanos() as f64 / CALLS as f64
    }
}

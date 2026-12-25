//! What new pages cost a process that takes one, two, four or more at once, measured on this
//! computer. Run it in release mode:
//!
//!   cargo run --release -p dsx-syscall --example pages
//!
//! A program that touches a new page has the host make it, enter it for the program's code and take
//! it up in the hypervisor, which is when the host fills it with zeros. This does the same steps with
//! as many pages as each line says and times each, and then the program's first write to them. It says
//! what more pages in the steps of one touch would cost, to be held against the touches they save.

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("this measures a compartment of Windows on x86-64");
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    windows::main()
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows {
    use dsx_memory::{Attach, Memory, PAGE};
    use dsx_syscall::x86_64::{Reg, Value};
    use dsx_syscall::{Access, Compartment, Exit, Pages, SyscallTrap};
    use std::time::Instant;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };

    const COUNTS: [u64; 5] = [1, 2, 4, 8, 16];
    const TIMES: u64 = 4000;
    /// Each time has its own part of the memory, so that no page is one the host had before.
    const PART: u64 = 16 * PAGE;
    const LEN: u64 = COUNTS.len() as u64 * TIMES * PART;
    const CODE_AT: u64 = 0x40_0000;
    const DATA_AT: u64 = 0x1000_0000;
    const STEPS: [&str; 4] = ["made", "entered", "taken up", "written to"];

    /// again: or byte [rsi], 1; add rsi, 0x1000; dec ecx; jnz again; syscall
    const TOUCHES: &[u8] = &[
        0x80, 0x0E, 0x01, 0x48, 0x81, 0xC6, 0, 0x10, 0, 0, 0xFF, 0xC9, 0x75, 0xF2, 0x0F, 0x05,
    ];

    pub fn main() {
        if !Compartment::available() {
            eprintln!("this computer's hypervisor is off");
            return;
        }
        let mut text = Pages::new(TOUCHES.len());
        text.bytes_mut()[..TOUCHES.len()].copy_from_slice(TOUCHES);
        // SAFETY: a new range anywhere the system chooses.
        let base =
            unsafe { VirtualAlloc(std::ptr::null(), LEN as usize, MEM_RESERVE, PAGE_READWRITE) };
        assert!(!base.is_null(), "{}", std::io::Error::last_os_error());
        let memory = Memory {
            base: base.cast(),
            len: LEN,
            write: true,
        };
        {
            // The memory outlives the compartment.
            let compartment = Compartment::new(SyscallTrap::Target).expect("a compartment");
            // SAFETY: as above.
            unsafe {
                let (code, len) = (text.bytes_mut().as_mut_ptr(), text.len());
                (compartment.attach(CODE_AT, code, len, Access::READ_EXECUTE)).expect("attached");
            }
            println!("{TIMES} times each; median us for all the pages of one time:");
            println!(
                "pages {:>10} {:>10} {:>10} {:>10} {:>10}  a page",
                STEPS[0], STEPS[1], STEPS[2], STEPS[3], "together"
            );
            for (index, pages) in COUNTS.into_iter().enumerate() {
                let first = index as u64 * TIMES * PART;
                let took = measured(&compartment, memory, first, pages);
                let all: f64 = took.iter().sum();
                let each = took.map(|us| format!("{us:>10.2}")).join(" ");
                println!("{pages:>5} {each} {all:>10.2}  {:.2}", all / pages as f64);
            }
        }
        // SAFETY: nothing has the memory any more.
        unsafe { VirtualFree(base, 0, MEM_RELEASE) };
    }

    /// Microseconds of each of [`STEPS`] for `pages` pages at once, in parts from `first` on.
    fn measured(
        compartment: &Compartment,
        memory: Memory,
        first: u64,
        pages: u64,
    ) -> [f64; STEPS.len()] {
        let mut thread = compartment.thread(CODE_AT, DATA_AT).expect("a thread");
        let mut steps = STEPS.map(|_| Vec::with_capacity(TIMES as usize));
        for time in 0..TIMES {
            let (at, len) = (first + time * PART, pages * PAGE);
            let mut took = [0; STEPS.len()];
            let start = Instant::now();
            // SAFETY: the pages are in the range that is reserved.
            let made = unsafe {
                let page = memory.base.add(at as usize).cast();
                VirtualAlloc(page, len as usize, MEM_COMMIT, PAGE_READWRITE)
            };
            took[0] = start.elapsed().as_nanos();
            assert!(!made.is_null(), "{}", std::io::Error::last_os_error());

            let start = Instant::now();
            // SAFETY: the memory outlives the compartment.
            unsafe {
                Attach::attach(
                    compartment,
                    DATA_AT + at,
                    memory,
                    at,
                    len,
                    Access::READ_WRITE,
                )
            }
            .expect("attached");
            took[1] = start.elapsed().as_nanos();

            let start = Instant::now();
            Attach::settle(compartment).expect("settled");
            took[2] = start.elapsed().as_nanos();

            thread
                .set(&[
                    (Reg::Rip, Value::Word(CODE_AT)),
                    (Reg::Rsi, Value::Word(DATA_AT + at)),
                    (Reg::Rcx, Value::Word(pages)),
                ])
                .expect("the thread's registers");
            let start = Instant::now();
            let exit = thread.run().expect("a run");
            took[3] = start.elapsed().as_nanos();
            assert_eq!(exit, Exit::Syscall);
            for (all, took) in steps.iter_mut().zip(took) {
                all.push(took);
            }
        }
        steps.map(|mut all| {
            all.sort_unstable();
            all[all.len() / 2] as f64 / 1000.0
        })
    }
}

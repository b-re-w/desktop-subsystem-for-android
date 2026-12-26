//! What it saves to have the hypervisor take up new pages before the program touches them, measured on
//! this computer. Run it in release mode; it ends within a minute:
//!
//!   cargo run --release -p dsx-syscall --features counts --example take_up
//!
//! A page that was entered for a program's code stops its processor at the first touch, until the
//! hypervisor has taken it up. One call can have it take up pages before (`WHvAdviseGpaRange`). It
//! takes its own time, so for a page or two the touch may cost less. This gives a program 1, 2, 4, 16 and 32
//! pages, once with the call and once without in turns, and times the call and the program's first write to
//! each page. "new" are pages the host fills with zeros in one of the two, "there" pages the host's
//! process wrote to before, as those of a file or of the kernel are.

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
    use dsx_syscall::{Access, Compartment, Exit, Pages, SyscallTrap, Thread};
    use std::time::Instant;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };

    const COUNTS: [u64; 5] = [1, 2, 4, 16, 32];
    /// Whether the host's process wrote to the pages before.
    const KINDS: [(&str, bool); 2] = [("new", false), ("there", true)];
    const TIMES: u64 = 500;
    /// Each time has its own part of the memory, so that no page is one the host had before.
    const PART: u64 = 32 * PAGE;
    const LEN: u64 = (COUNTS.len() * KINDS.len()) as u64 * 2 * TIMES * PART;
    const CODE_AT: u64 = 0x40_0000;
    const DATA_AT: u64 = 0x1000_0000;

    /// again: or byte [rsi], 1; add rsi, 0x1000; dec ecx; jnz again; syscall
    const TOUCHES: &[u8] = &[
        0x80, 0x0E, 0x01, 0x48, 0x81, 0xC6, 0, 0x10, 0, 0, 0xFF, 0xC9, 0x75, 0xF2, 0x0F, 0x05,
    ];

    /// The times of one way, in nanoseconds: of the call that takes the pages up, of the touches, and of both.
    #[derive(Default)]
    struct Took([Vec<u128>; 3]);

    impl Took {
        fn add(&mut self, [call, touches]: [u128; 2]) {
            for (all, one) in self.0.iter_mut().zip([call, touches, call + touches]) {
                all.push(one);
            }
        }

        /// The median of each, and of the last also the quarters, in microseconds.
        fn sums(&mut self) -> [f64; 5] {
            let [call, touches, both] = &mut self.0;
            let at = |all: &mut Vec<u128>, part: usize| {
                all.sort_unstable();
                all[all.len() * part / 4] as f64 / 1000.0
            };
            [
                at(call, 2),
                at(touches, 2),
                at(both, 2),
                at(both, 1),
                at(both, 3),
            ]
        }
    }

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
            let mut thread = compartment.thread(CODE_AT, DATA_AT).expect("a thread");
            println!("{TIMES} times each way, in turns; median us for all the pages of one time");
            println!("              taken up before                      left to the touch");
            println!(
                "pages kind      call  touches   both (quarters)      touches (quarters)     saved"
            );
            let mut next = 0;
            for (kind, there) in KINDS {
                for pages in COUNTS {
                    let mut took = [Took::default(), Took::default()];
                    for time in 0..TIMES {
                        // Neither way always comes first.
                        for way in [time % 2, 1 - time % 2] {
                            let one = once(
                                &compartment,
                                &mut thread,
                                memory,
                                next,
                                pages,
                                there,
                                way == 0,
                            );
                            took[way as usize].add(one);
                            next += PART;
                        }
                    }
                    let [up, left] = &mut took;
                    let ([call, touches, both, low, high], [_, _, alone, from, to]) =
                        (up.sums(), left.sums());
                    println!(
                        "{pages:>5} {kind:<6} {call:>7.1} {touches:>8.1} {both:>6.1} ({low:.1} to {high:.1})  \
                         {alone:>10.1} ({from:.1} to {to:.1})  {:>8.1}",
                        alone - both
                    );
                }
            }
        }
        // SAFETY: nothing has the memory any more.
        unsafe { VirtualFree(base, 0, MEM_RELEASE) };
    }

    /// The nanoseconds of taking up `pages` pages from `at` on, or of leaving them, and of the program's
    /// first write to each.
    fn once(
        compartment: &Compartment,
        thread: &mut Thread<'_>,
        memory: Memory,
        at: u64,
        pages: u64,
        there: bool,
        take_up: bool,
    ) -> [u128; 2] {
        let len = pages * PAGE;
        // SAFETY: the pages are in the range that is reserved, and nothing else uses them.
        unsafe {
            let first = memory.base.add(at as usize);
            let made = VirtualAlloc(first.cast(), len as usize, MEM_COMMIT, PAGE_READWRITE);
            assert!(!made.is_null(), "{}", std::io::Error::last_os_error());
            for page in 0..if there { pages } else { 0 } {
                first.add((page * PAGE) as usize).write_volatile(1);
            }
            // The memory outlives the compartment.
            let access = Access::READ_WRITE;
            Attach::attach(compartment, DATA_AT + at, memory, at, len, access).expect("attached");
        }
        let start = Instant::now();
        if !take_up {
            compartment.leave_to_touch();
        }
        Attach::settle(compartment).expect("settled");
        let call = start.elapsed().as_nanos();
        thread
            .set(&[
                (Reg::Rip, Value::Word(CODE_AT)),
                (Reg::Rsi, Value::Word(DATA_AT + at)),
                (Reg::Rcx, Value::Word(pages)),
            ])
            .expect("the thread's registers");
        let start = Instant::now();
        let exit = thread.run().expect("a run");
        let touches = start.elapsed().as_nanos();
        assert_eq!(exit, Exit::Syscall);
        [call, touches]
    }
}

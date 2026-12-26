//! What a system call costs on its way out of a compartment and back, measured on this
//! computer. Run it in release mode:
//!
//!   cargo run --release -p dsx-syscall --example cost
//!
//! It prints the time of one round trip for each way a `syscall` can leave the compartment,
//! with and without reading the call's registers, and the time of one hand-off to another
//! process and back, which is what it costs when the guest's kernel is another process: once
//! with two events, and once through a channel, whose sides stay awake between close calls.
//!
//! Then the same channel with its two sides on processors that lie near each other or far apart,
//! which says what the host's choice of a processor for each costs a call.
//!
//! After that the other side works for a while before it answers, and each side waits awake for as
//! long as it does now or twice that. Beside what a call takes then is what both sides together were
//! on a processor for. A longer wait awake is worth it only where it takes less time and no more of
//! the processor than the sleep and the wake it saves.
//!
//! Then this side works as well before it asks, longer than the other waits awake, as a guest's code
//! and what its process does for it mostly do. The other side sleeps by then. The call goes through a
//! channel, whose sides hand over to each other when that is less than to wait awake. Beside that the
//! other side is handed the call with two events, by one call of the host's that wakes it and sleeps, and
//! answers with a wake alone; or each side hands over to the other so. What is said is what each way
//! takes beside the work of both.
//!
//! Last comes work that leaves for nothing, as this program's own code and in a compartment:
//! integer steps, and reads of one word in each page of more and more memory. The difference is
//! what the hypervisor's second set of page tables costs each address a processor looks up.

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "common/ran.rs"]
mod ran;

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("this host has no compartment to measure");
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    windows::main()
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows {
    use super::ran::{cycles, cycles_a_nanosecond};
    use dsx_memory::peer::Right;
    use dsx_memory::Peer;
    use dsx_syscall::x86_64::{Reg, Value};
    use dsx_syscall::{
        Access, Call, Channel, Compartment, Exit, Pages, Reply, Request, SyscallTrap,
    };
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION, SYSTEM_CPU_SET_INFORMATION_0_0,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentThread, SetEvent, SetThreadSelectedCpuSets, SignalObjectAndWait,
        WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::System::WindowsProgramming::QueryProcessCycleTime;

    const CODE_AT: u64 = 0x40_0000;
    const ROUNDS: u32 = 200_000;
    // syscall; jmp back to it
    const LOOP: &[u8] = &[0x0F, 0x05, 0xEB, 0xFC];

    pub fn main() {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        match arguments.as_slice() {
            [] => {}
            [name] => return answer(name),
            [_, spin, set] => return serve(spin, set),
            [_, name, works, both] => return take_over(name, works, both),
            _ => panic!("no such arguments"),
        }
        if !Compartment::available() {
            eprintln!("this computer's hypervisor is off");
            return;
        }
        println!("rounds: {ROUNDS}");
        for trap in [SyscallTrap::Target, SyscallTrap::Undefined] {
            println!(
                "{trap:?}, the call only:            {:>7.0} ns",
                exits(trap, false)
            );
            println!(
                "{trap:?}, with its registers:       {:>7.0} ns",
                exits(trap, true)
            );
        }
        let (page, split) = attach();
        println!("attach one page and detach it:        {page:>7.0} ns");
        println!("a private copy inside 1024 pages:     {split:>7.0} ns");
        println!("a page that is replaced as code writes to it, the median of each part:");
        for (what, took) in replaced() {
            println!("{what:<37} {took:>7} ns");
        }
        println!(
            "hand-off to another process and back: {:>7.0} ns",
            hand_off()
        );
        println!(
            "the same through a channel:           {:>7.0} ns",
            channel(Channel::SPIN, None, (0, 0)).0
        );
        println!(
            "a channel whose sides sleep at once:  {:>7.0} ns",
            channel(Duration::ZERO, None, (0, 0)).0
        );
        println!("where the two sides of a channel run:   awake   sleep at once");
        for (place, [ours, theirs]) in places() {
            let [awake, asleep] = [Channel::SPIN, Duration::ZERO]
                .map(|spin| channel(spin, Some((ours, theirs)), (0, 0)).0);
            println!("{place:<37} {awake:>7.0} {asleep:>15.0} ns");
        }
        println!("ns a call, and on a processor for it:    awake as now   twice as long");
        for works in [0, 10, 20, 25, 30, 35, 40, 60, 100] {
            let [(now, now_busy), (twice, twice_busy)] =
                [Channel::SPIN, 2 * Channel::SPIN].map(|spin| channel(spin, None, (0, works)));
            println!(
                "  the other side works for {works:>3} us   {now:>7.0} {now_busy:>7.0} \
                 {twice:>7.0} {twice_busy:>7.0}"
            );
        }
        println!("ns a call beside the work, and on a processor for it:");
        println!("  this side, the other    by the channel    handed the call     both hand over");
        for works in [(60, 0), (60, 10), (60, 30), (60, 60), (200, 30), (1000, 30)] {
            let ways = [
                channel(Channel::SPIN, None, works),
                handed(works, false),
                handed(works, true),
            ];
            let beside = |took: f64| took - ((works.0 + works.1) * 1000) as f64;
            let ways =
                ways.map(|(took, busy)| format!("{:>9.0} {:>8.0}", beside(took), beside(busy)));
            println!("  {:>5} us {:>7} us {}", works.0, works.1, ways.join(" "));
        }
        println!("one core's plain work, ns a step:        here   in a compartment");
        for work in WORKS {
            let (here, inside) = plain(work);
            println!("{:<37} {here:>8.3} {inside:>18.3}", work.0);
        }
    }

    /// Plain work that asks nobody for anything: what it is, the bytes of memory it walks, 0 for
    /// a loop of integer steps, and how many steps it makes.
    type Work = (&'static str, usize, u64);
    const WORKS: [Work; 4] = [
        ("integer steps", 0, 400_000_000),
        ("a word in each 4 KiB of 2 MiB", 2 << 20, 20_000_000),
        ("a word in each 4 KiB of 32 MiB", 32 << 20, 20_000_000),
        ("a word in each 4 KiB of 256 MiB", 256 << 20, 20_000_000),
    ];

    /// The code of [`plain`], the same bytes here and in a compartment: `rdi` steps, each one
    /// that waits for the step before. With `rsi` 0 they are integer steps. Else each reads the
    /// word at `rsi`, which says where the next one is.
    ///
    ///   test rsi, rsi; jz 2f; 1: mov rsi, [rsi]; dec rdi; jnz 1b; jmp 3f;
    ///   2: dec rdi; jnz 2b; 3: ret
    const STEPS: [u8; 24] = [
        0x48, 0x85, 0xF6, 0x74, 0x0A, 0x48, 0x8B, 0x36, 0x48, 0xFF, 0xCF, 0x75, 0xF8, 0xEB, 0x05,
        0x48, 0xFF, 0xCF, 0x75, 0xFB, 0xC3, 0xCC, 0xCC, 0xCC,
    ];

    /// Nanoseconds for one step of `work` as this program's own code, and in a compartment over
    /// the same memory.
    fn plain((_, bytes, steps): Work) -> (f64, f64) {
        use windows_sys::Win32::System::Memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
        };
        const STACK: u64 = 0x50_0000;
        const WALKED: u64 = 0x1000_0000;
        let mut memory = Pages::new(bytes.max(4096));
        // A ring through one word of each page. The next page is a fixed odd number of pages on,
        // so that no prefetcher sees a stride it follows, and the word is in another line of
        // each page, so that the pages do not share one set of the cache.
        let pages = bytes / 4096;
        let base = memory.bytes_mut().as_mut_ptr();
        let word = |page: usize| page * 4096 + page % 61 * 64;
        let ring = |at: u64| {
            for page in 0..pages {
                let next = at + word((page + 2531) % pages) as u64;
                // SAFETY: a page of `memory`, which is `pages` pages long; the word is inside it.
                unsafe { base.add(word(page)).cast::<u64>().write(next) };
            }
        };
        // SAFETY: memory of this function's own, as long as the code it is given.
        let code = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE,
            )
        };
        assert!(!code.is_null(), "memory for the code");
        // SAFETY: as above. The code keeps to the registers and the memory it is given.
        let run = unsafe {
            std::ptr::copy_nonoverlapping(STEPS.as_ptr(), code.cast(), STEPS.len());
            std::mem::transmute::<*mut core::ffi::c_void, unsafe extern "sysv64" fn(u64, u64)>(code)
        };
        ring(base as u64);
        let first = if pages == 0 { 0 } else { base as u64 };
        // SAFETY: the ring's words are in `memory` alone, which nothing else uses meanwhile.
        let here = unsafe {
            run(steps / 20, first);
            let start = Instant::now();
            run(steps, first);
            start.elapsed()
        };
        // SAFETY: allocated above, and not run any more.
        unsafe { VirtualFree(code, 0, MEM_RELEASE) };

        ring(WALKED);
        // call rax; syscall; jmp back to the syscall
        let mut text = Pages::new(4096);
        text.bytes_mut()[..6].copy_from_slice(&[0xFF, 0xD0, 0x0F, 0x05, 0xEB, 0xFC]);
        text.bytes_mut()[0x100..0x100 + STEPS.len()].copy_from_slice(&STEPS);
        let mut stack = Pages::new(4096);
        let compartment = Compartment::new(SyscallTrap::Target).expect("a compartment");
        // SAFETY: the pages outlive the compartment's use of them in this function.
        unsafe {
            for (at, pages, access) in [
                (CODE_AT, &mut text, Access::READ_EXECUTE),
                (STACK, &mut stack, Access::READ_WRITE),
                (WALKED, &mut memory, Access::READ_WRITE),
            ] {
                let len = pages.len();
                (compartment.attach(at, pages.bytes_mut().as_mut_ptr(), len, access))
                    .expect("attached");
            }
        }
        let inside = |steps: u64| {
            let first = if pages == 0 { 0 } else { WALKED };
            let mut thread = compartment
                .thread(CODE_AT, STACK + 0x800)
                .expect("a thread");
            thread
                .set(&[
                    (Reg::Rax, Value::Word(CODE_AT + 0x100)),
                    (Reg::Rdi, Value::Word(steps)),
                    (Reg::Rsi, Value::Word(first)),
                ])
                .expect("its registers");
            let start = Instant::now();
            assert_eq!(thread.run().expect("it runs"), Exit::Syscall);
            start.elapsed()
        };
        inside(steps / 20);
        let inside = inside(steps);
        let each = |took: Duration| took.as_nanos() as f64 / steps as f64;
        (each(here), each(inside))
    }

    /// The host's processors, each with the number of its CPU set: what a program may ask the
    /// scheduler to prefer for a thread. Unlike an affinity it takes no processor from anybody.
    fn sets() -> Vec<SYSTEM_CPU_SET_INFORMATION_0_0> {
        let mut length = 0;
        // SAFETY: with no room, the call only says how much it needs. No process is named.
        unsafe {
            GetSystemCpuSetInformation(
                std::ptr::null_mut(),
                0,
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        let one = std::mem::size_of::<SYSTEM_CPU_SET_INFORMATION>();
        let mut sets = vec![SYSTEM_CPU_SET_INFORMATION::default(); length as usize / one];
        // SAFETY: the buffer has room for `length` bytes; each entry is one structure long.
        let read = unsafe {
            GetSystemCpuSetInformation(
                sets.as_mut_ptr(),
                length,
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_ne!(read, 0, "the computer's processors");
        // SAFETY: the system knows no other kind of entry, and wrote each.
        (sets.iter())
            .map(|set| unsafe { set.Anonymous.CpuSet })
            .collect()
    }

    /// The places of the two sides that are told apart, those of them this computer has.
    fn places() -> Vec<(&'static str, [u32; 2])> {
        let sets = sets();
        let fastest = sets
            .iter()
            .map(|set| set.EfficiencyClass)
            .max()
            .unwrap_or(0);
        let fast = |set: &&SYSTEM_CPU_SET_INFORMATION_0_0| set.EfficiencyClass == fastest;
        // Not the first, which the system's own interrupts prefer.
        let Some(own) = sets.iter().filter(fast).nth(2).or(sets.first()) else {
            return Vec::new();
        };
        let slow = |set: &&SYSTEM_CPU_SET_INFORMATION_0_0| set.EfficiencyClass != fastest;
        let first_slow = sets.iter().find(slow);
        let pair = |one: Option<&SYSTEM_CPU_SET_INFORMATION_0_0>,
                    other: Option<&SYSTEM_CPU_SET_INFORMATION_0_0>| {
            Some([one?.Id, other?.Id])
        };
        [
            ("both on one processor", pair(Some(own), Some(own))),
            (
                "the two of one fast core",
                pair(
                    Some(own),
                    (sets.iter()).find(|set| set.CoreIndex == own.CoreIndex && set.Id != own.Id),
                ),
            ),
            (
                "two fast cores",
                pair(
                    Some(own),
                    (sets.iter().filter(fast)).find(|set| set.CoreIndex != own.CoreIndex),
                ),
            ),
            ("a fast core and a slow one", pair(Some(own), first_slow)),
            (
                "two slow cores",
                pair(first_slow, sets.iter().filter(slow).nth(1)),
            ),
        ]
        .into_iter()
        .filter_map(|(place, sets)| Some((place, sets?)))
        .collect()
    }

    /// Has the calling thread prefer the processor of `set`, or none.
    fn prefer(set: Option<u32>) {
        let sets = set.as_slice();
        // SAFETY: the call reads as many numbers as it is told, and none for none.
        let done = unsafe {
            SetThreadSelectedCpuSets(GetCurrentThread(), sets.as_ptr(), sets.len() as u32)
        };
        assert_ne!(done, 0, "a preferred processor");
    }

    /// Nanoseconds for one call through a channel to another process and back, and those that both
    /// sides together were on a processor for it. `on` is the CPU set of this side and of the other,
    /// and `ours` and `works` the microseconds this one works before it asks and the other before it
    /// answers.
    fn channel(spin: Duration, on: Option<(u32, u32)>, (ours, works): (u64, u64)) -> (f64, f64) {
        let rounds = rounds((ours, works));
        let channel = Arc::new(Channel::create(spin).expect("a channel"));
        let mut other = Command::new(std::env::current_exe().unwrap())
            .args(["serve", &spin.as_micros().to_string()])
            .arg(on.map_or("any".to_string(), |(_, theirs)| theirs.to_string()))
            .stdin(Stdio::piped())
            .spawn()
            .expect("the other process");
        // The process inherits nothing: it is given handles of its own once it is there, and is
        // told their values on its input.
        let peer = Peer::of(&other).expect("the other process");
        let [slot, kernel, caller] = channel.handles();
        let handles = [
            (slot, Right::MapWrite),
            (kernel, Right::Set),
            (caller, Right::Wait),
        ]
        .map(|(handle, right)| peer.give(handle, right).expect("a handle for it"));
        let mut input = other.stdin.take().expect("its input");
        writeln!(input, "{} {} {}", handles[0], handles[1], handles[2]).expect("told");
        // A call to a process that is gone has no answer: when it ends, the channel is closed.
        let watched = channel.clone();
        let watch = std::thread::spawn(move || {
            let ended = other.wait();
            watched.close();
            ended
        });
        let call = Call {
            number: 39,
            arguments: [works, 0, 0, 0, 0, 0],
            next: 0,
        };
        prefer(on.map(|(ours, _)| ours));
        // Each answer is what the other side was on a processor for until then.
        let mut theirs = 0;
        for _ in 0..1000 {
            theirs = channel.call(call).expect("an answer");
        }
        let (start, began, before) = (Instant::now(), cycles(), theirs);
        for _ in 0..rounds {
            work(ours);
            theirs = channel.call(call).expect("an answer");
        }
        let elapsed = start.elapsed();
        let busy = (cycles() - began + theirs - before) as f64 / cycles_a_nanosecond();
        prefer(None);
        channel.close();
        let ended = watch.join().expect("the watch").expect("its end");
        assert!(ended.success(), "the other process: {ended}");
        (
            elapsed.as_nanos() as f64 / rounds as f64,
            busy / rounds as f64,
        )
    }

    /// The other process of [`channel`]: answers each call until the channel closes.
    fn serve(spin: &str, set: &str) {
        prefer(set.parse().ok());
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).expect("the handles");
        let handles: Vec<usize> = (line.split_whitespace())
            .map(|handle| handle.parse().expect("a handle"))
            .collect();
        let handles = handles.try_into().expect("three handles");
        let spin = Duration::from_micros(spin.parse().expect("a number"));
        // SAFETY: the process that made the channel gave this one the handles, for it alone.
        let channel = unsafe { Channel::open(handles, spin) }.expect("the channel");
        let mut asked = channel.next();
        while let Some(Request::Syscall(call)) = asked {
            work(call.arguments[0]);
            asked = channel.reply_and_next(Reply::Return(cycles()));
        }
    }

    /// How often a call is made whose two sides work for so many microseconds.
    fn rounds(works: (u64, u64)) -> u32 {
        match works.0 + works.1 {
            0 => ROUNDS,
            1..=500 => ROUNDS / 20,
            _ => ROUNDS / 100,
        }
    }

    /// Is on a processor for `microseconds`.
    fn work(microseconds: u64) {
        let (start, works) = (Instant::now(), Duration::from_micros(microseconds));
        while start.elapsed() < works {
            std::hint::spin_loop();
        }
    }

    /// As [`channel`], of two sides that sleep as soon as they asked or answered: this one hands the
    /// other its call, and the other answers the same way with `both`. Without, it wakes this one and
    /// waits awake for the next call first, as the side of a channel does.
    fn handed((ours, works): (u64, u64), both: bool) -> (f64, f64) {
        let name = format!("dsx-syscall-cost-over-{}", std::process::id());
        let (call, done) = (
            event(&format!("{name}-call")),
            event(&format!("{name}-done")),
        );
        let mut other = Command::new(std::env::current_exe().unwrap())
            .args(["over", &name, &works.to_string(), &both.to_string()])
            .spawn()
            .expect("the other process");
        let theirs = || {
            let mut cycles = 0;
            // SAFETY: the handle is the other process's, open for as long as `other` is.
            unsafe { QueryProcessCycleTime(other.as_raw_handle() as HANDLE, &mut cycles) };
            cycles
        };
        let rounds = rounds((ours, works));
        // SAFETY: both handles are this function's own events.
        let one = || unsafe { SignalObjectAndWait(call, done, INFINITE, 0) };
        for _ in 0..1000 {
            one();
        }
        let (start, began, before) = (Instant::now(), cycles(), theirs());
        for _ in 0..rounds {
            work(ours);
            one();
        }
        let elapsed = start.elapsed();
        let busy = (cycles() - began + theirs() - before) as f64 / cycles_a_nanosecond();
        let _ = other.kill();
        let _ = other.wait();
        // SAFETY: as above, and nothing uses them after this.
        unsafe {
            CloseHandle(call);
            CloseHandle(done);
        }
        (
            elapsed.as_nanos() as f64 / rounds as f64,
            busy / rounds as f64,
        )
    }

    /// The other process of [`handed`], until it is stopped.
    fn take_over(name: &str, works: &str, both: &str) {
        let (call, done) = (
            event(&format!("{name}-call")),
            event(&format!("{name}-done")),
        );
        let works = works.parse().expect("a number");
        let both = both.parse().expect("true or false");
        // SAFETY: both handles are this function's own events.
        unsafe {
            WaitForSingleObject(call, INFINITE);
            loop {
                work(works);
                if both {
                    SignalObjectAndWait(done, call, INFINITE, 0);
                } else {
                    SetEvent(done);
                    work(Channel::SPIN.as_micros() as u64);
                    WaitForSingleObject(call, INFINITE);
                }
            }
        }
    }

    /// Nanoseconds to attach one page and detach it again, and for the call that gives one
    /// page in the middle of 1024 shared pages a private copy (a fork's write fault).
    fn attach() -> (f64, f64) {
        use dsx_memory::{AddressSpace, Change, Pool, PAGE};
        const ROUNDS: u32 = 20_000;
        let pool = std::sync::Arc::new(Pool::create(2048 * PAGE).expect("a pool"));
        pool.commit(0, 2048 * PAGE).expect("committed");
        let compartment = Compartment::new(SyscallTrap::Target).expect("a compartment");
        let mut space = AddressSpace::new(pool);
        let map = |guest: u64, pages: u64, at: u64, access: Access| Change::Map {
            guest,
            pages,
            at: at * PAGE,
            access,
        };
        let one = [
            map(CODE_AT, 1, 0, Access::READ_WRITE),
            Change::Unmap {
                guest: CODE_AT,
                pages: 1,
            },
        ];
        let start = Instant::now();
        for _ in 0..ROUNDS {
            space.apply(&compartment, one).expect("applied");
        }
        let page = start.elapsed().as_nanos() as f64 / ROUNDS as f64;

        let shared = [map(CODE_AT, 1024, 0, Access::READ)];
        let copy = [map(CODE_AT + 512 * PAGE, 1, 1500, Access::READ_WRITE)];
        let mut split = std::time::Duration::ZERO;
        for _ in 0..ROUNDS / 10 {
            space.apply(&compartment, shared).expect("applied");
            let start = Instant::now();
            space.apply(&compartment, copy).expect("applied");
            split += start.elapsed();
        }
        (page, split.as_nanos() as f64 / (ROUNDS / 10) as f64)
    }

    /// Nanoseconds for each part of what a process does itself for a write to a page that its code may
    /// only read, and that is replaced by another. A refused write takes longer than a call (above) by
    /// what a processor takes to forget where its page tables led. Another page takes longer than the
    /// same with other access by what the hypervisor takes to take it up.
    fn replaced() -> Vec<(&'static str, u128)> {
        use dsx_memory::{AddressSpace, Change, Pool, PAGE};
        const DATA_AT: u64 = 0x60_0000;
        const TIMES: usize = 5000;
        // mov al, [DATA_AT]; inc al; mov [DATA_AT], al; syscall; back to the first
        const WRITES: &[u8] = &[
            0x8A, 0x04, 0x25, 0x00, 0x00, 0x60, 0x00, 0xFE, 0xC0, 0x88, 0x04, 0x25, 0x00, 0x00,
            0x60, 0x00, 0x0F, 0x05, 0xEB, 0xEC,
        ];
        let map = |guest, at, access| Change::Map {
            guest,
            pages: 1,
            at,
            access,
        };
        let pool = Arc::new(Pool::create(16 * PAGE).expect("a pool"));
        pool.commit(0, 3 * PAGE).expect("committed");
        pool.write(0, WRITES).expect("the code");
        let compartment = Compartment::new(SyscallTrap::Target).expect("a compartment");
        let mut space = AddressSpace::new(pool);
        let code = [map(CODE_AT, 0, Access::READ_EXECUTE)];
        space.apply(&compartment, code).expect("the code's page");
        let mut thread = compartment
            .thread(CODE_AT, CODE_AT + 0x800)
            .expect("a thread");
        let mut parts: Vec<(&'static str, Vec<u128>)> = Vec::new();
        for _ in 0..TIMES {
            let mut part = 0;
            let mut timed = |what, act: &mut dyn FnMut()| {
                let start = Instant::now();
                act();
                let took = start.elapsed().as_nanos();
                if parts.len() == part {
                    parts.push((what, Vec::new()));
                }
                parts[part].1.push(took);
                part += 1;
            };
            let refused = |exit| matches!(exit, Exit::Memory { write: true, .. });
            let shared = [map(DATA_AT, PAGE, Access::READ)];
            space.apply(&compartment, shared).expect("applied");
            timed("  the page read, a write refused:", &mut || {
                assert!(refused(thread.run().unwrap()));
            });
            timed("  refused once more:", &mut || {
                assert!(refused(thread.run().unwrap()));
            });
            timed("  another page attached there:", &mut || {
                let copy = [map(DATA_AT, 2 * PAGE, Access::READ_WRITE)];
                space.apply(&compartment, copy).expect("applied");
            });
            timed("  the write, and a call:", &mut || {
                assert_eq!(thread.run().unwrap(), Exit::Syscall);
            });
            timed("  a write there again, and a call:", &mut || {
                assert_eq!(thread.run().unwrap(), Exit::Syscall);
            });
            timed("  the same page, only to be read:", &mut || {
                let read = [map(DATA_AT, 2 * PAGE, Access::READ)];
                space.apply(&compartment, read).expect("applied");
            });
        }
        (parts.into_iter())
            .map(|(what, mut took)| {
                took.sort();
                (what, took[took.len() / 2])
            })
            .collect()
    }

    /// Nanoseconds for one `syscall` to leave the compartment and the thread to be back in it.
    fn exits(trap: SyscallTrap, registers: bool) -> f64 {
        let compartment = Compartment::new(trap).expect("a compartment");
        let mut text = Pages::new(LOOP.len());
        text.bytes_mut()[..LOOP.len()].copy_from_slice(LOOP);
        // SAFETY: `text` outlives the compartment's use of it in this function.
        unsafe {
            compartment
                .attach(
                    CODE_AT,
                    text.bytes_mut().as_mut_ptr(),
                    text.len(),
                    Access::READ_EXECUTE,
                )
                .expect("code attached");
        }
        let mut thread = compartment
            .thread(CODE_AT, CODE_AT + 0x800)
            .expect("a thread");
        let arguments = [
            Reg::Rax,
            Reg::Rdi,
            Reg::Rsi,
            Reg::Rdx,
            Reg::R10,
            Reg::R8,
            Reg::R9,
        ];
        let one = |thread: &mut dsx_syscall::Thread| {
            assert_eq!(thread.run().unwrap(), Exit::Syscall);
            if registers {
                let read = thread.get(&arguments).unwrap();
                thread.set(&[(Reg::Rax, Value::Word(read[0]))]).unwrap();
            }
        };
        for _ in 0..1000 {
            one(&mut thread);
        }
        let start = Instant::now();
        for _ in 0..ROUNDS {
            one(&mut thread);
        }
        start.elapsed().as_nanos() as f64 / ROUNDS as f64
    }

    fn event(name: &str) -> HANDLE {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name is a NUL-terminated string that lives across the call.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr()) };
        assert!(!handle.is_null(), "an event");
        handle
    }

    /// Nanoseconds for one process to wake another and be woken by it in turn.
    fn hand_off() -> f64 {
        let name = format!("dsx-syscall-cost-{}", std::process::id());
        let (call, done) = (
            event(&format!("{name}-call")),
            event(&format!("{name}-done")),
        );
        let mut other = std::process::Command::new(std::env::current_exe().unwrap())
            .arg(&name)
            .spawn()
            .expect("the other process");
        // SAFETY: both handles are this function's own events.
        let elapsed = unsafe {
            for _ in 0..1000 {
                SignalObjectAndWait(call, done, INFINITE, 0);
            }
            let start = Instant::now();
            for _ in 0..ROUNDS {
                SignalObjectAndWait(call, done, INFINITE, 0);
            }
            let elapsed = start.elapsed();
            CloseHandle(call);
            CloseHandle(done);
            elapsed
        };
        let _ = other.kill();
        let _ = other.wait();
        elapsed.as_nanos() as f64 / ROUNDS as f64
    }

    /// The other process: answers each call at once, until it is stopped.
    fn answer(name: &str) {
        let (call, done) = (
            event(&format!("{name}-call")),
            event(&format!("{name}-done")),
        );
        // SAFETY: both handles are this function's own events.
        unsafe {
            WaitForSingleObject(call, INFINITE);
            loop {
                SetEvent(done);
                WaitForSingleObject(call, INFINITE);
            }
        }
    }
}

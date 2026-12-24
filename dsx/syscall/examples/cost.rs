//! What a system call costs on its way out of a compartment and back, measured on this
//! computer. Run it in release mode:
//!
//!   cargo run --release -p dsx-syscall --example cost
//!
//! It prints the time of one round trip for each way a `syscall` can leave the compartment,
//! with and without reading the call's registers, and the time of one hand-off to another
//! process and back, which is what it costs when the guest's kernel is another process: once
//! with two events, and once through a channel, whose sides stay awake between close calls.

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
    use dsx_memory::Peer;
    use dsx_syscall::x86_64::{Reg, Value};
    use dsx_syscall::{Access, Call, Channel, Compartment, Exit, Pages, Request, SyscallTrap};
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, SetEvent, SignalObjectAndWait, WaitForSingleObject, INFINITE,
    };

    const CODE_AT: u64 = 0x40_0000;
    const ROUNDS: u32 = 200_000;
    // syscall; jmp back to it
    const LOOP: &[u8] = &[0x0F, 0x05, 0xEB, 0xFC];

    pub fn main() {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        match arguments.as_slice() {
            [] => {}
            [name] => return answer(name),
            [_, spin] => return serve(spin),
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
        println!(
            "hand-off to another process and back: {:>7.0} ns",
            hand_off()
        );
        println!(
            "the same through a channel:           {:>7.0} ns",
            channel(Channel::SPIN)
        );
        println!(
            "a channel whose sides sleep at once:  {:>7.0} ns",
            channel(Duration::ZERO)
        );
    }

    /// Nanoseconds for one call through a channel to another process and back.
    fn channel(spin: Duration) -> f64 {
        let channel = Arc::new(Channel::create(spin).expect("a channel"));
        let mut other = Command::new(std::env::current_exe().unwrap())
            .args(["serve", &spin.as_micros().to_string()])
            .stdin(Stdio::piped())
            .spawn()
            .expect("the other process");
        // The process inherits nothing: it is given handles of its own once it is there, and is
        // told their values on its input.
        let peer = Peer::of(&other).expect("the other process");
        let handles = (channel.handles()).map(|handle| peer.give(handle).expect("a handle for it"));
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
            arguments: [0; 6],
            next: 0,
        };
        for _ in 0..1000 {
            channel.call(call).expect("an answer");
        }
        let start = Instant::now();
        for _ in 0..ROUNDS {
            channel.call(call).expect("an answer");
        }
        let elapsed = start.elapsed();
        channel.close();
        let ended = watch.join().expect("the watch").expect("its end");
        assert!(ended.success(), "the other process: {ended}");
        elapsed.as_nanos() as f64 / ROUNDS as f64
    }

    /// The other process of [`channel`]: answers each call until the channel closes.
    fn serve(spin: &str) {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).expect("the handles");
        let handles: Vec<usize> = (line.split_whitespace())
            .map(|handle| handle.parse().expect("a handle"))
            .collect();
        let handles = handles.try_into().expect("three handles");
        let spin = Duration::from_micros(spin.parse().expect("a number"));
        // SAFETY: the process that made the channel gave this one the handles, for it alone.
        let channel = unsafe { Channel::open(handles, spin) }.expect("the channel");
        while let Some(Request::Syscall(call)) = channel.next() {
            channel.answer(call.number);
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

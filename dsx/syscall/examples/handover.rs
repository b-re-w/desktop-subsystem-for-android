//! How long two processes of this Windows computer take to wake each other in turn, by how the one that wakes
//! goes to sleep. It is all that is left of a request between two guest programs once their threads sleep in
//! their compartments. Run it in release mode:
//!
//!   cargo run --release -p dsx-syscall --example handover
//!
//! - `SetEvent`, and then a wait for one event, or for two, as a thread waits that is woken in two ways.
//! - `SignalObjectAndWait`, one call for both, for which the host may go from the one thread to the other.
//! - Each as the host places the threads, and with both on one processor.
//! - Each round right after the last, and after a pause: a processor that slept takes longer to wake.
//!
//! A row says the tenth, the middle and the ninetieth of a hundred rounds, there and back, in microseconds.

#[cfg(not(windows))]
fn main() {
    eprintln!("this measures the events of Windows");
}

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    windows::main()
}

#[cfg(windows)]
mod windows {
    use std::io::{Error, Result};
    use std::process::Command;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentThread, SetEvent, SetThreadAffinityMask, SignalObjectAndWait,
        WaitForMultipleObjects, WaitForSingleObject,
    };

    const ROUNDS: usize = 4000;
    const PAUSED: usize = 300;
    const FIRST: usize = 100;
    /// The other process ended if it takes as long.
    const LONG: u32 = 10_000;

    #[derive(Clone, Copy, PartialEq)]
    enum Way {
        One,
        Two,
        AtOnce,
    }

    const WAYS: [(Way, &str); 3] = [
        (Way::One, "SetEvent, a wait for one"),
        (Way::Two, "SetEvent, a wait for two"),
        (Way::AtOnce, "SignalObjectAndWait"),
    ];

    /// The events of one process: the one that it is woken by, one that nobody rings, and the other's.
    struct Events {
        mine: HANDLE,
        nobodys: HANDLE,
        others: HANDLE,
    }

    fn event(name: &str) -> Result<HANDLE> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero, and the event has the default access.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        match event.is_null() {
            true => Err(Error::last_os_error()),
            false => Ok(event),
        }
    }

    impl Events {
        /// Those of the process `of`, as the one that begins a round has them or, with `answers`, the other.
        fn of(run: &str, answers: bool) -> Result<Events> {
            let [asked, answered] = [
                event(&format!("{run}-asked"))?,
                event(&format!("{run}-answered"))?,
            ];
            let (mine, others) = match answers {
                true => (asked, answered),
                false => (answered, asked),
            };
            // SAFETY: an event without a name.
            let nobodys = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
            Ok(Events {
                mine,
                nobodys,
                others,
            })
        }

        fn waits(&self, way: Way) -> Result<()> {
            let both = [self.mine, self.nobodys];
            // SAFETY: events of this value, which are there as long as the process.
            let over = unsafe {
                match way {
                    Way::Two => WaitForMultipleObjects(2, both.as_ptr(), 0, LONG),
                    _ => WaitForSingleObject(self.mine, LONG),
                }
            };
            ended(over)
        }

        fn wakes_and_waits(&self, way: Way) -> Result<()> {
            if way == Way::AtOnce {
                // SAFETY: as above.
                return ended(unsafe { SignalObjectAndWait(self.others, self.mine, LONG, 0) });
            }
            // SAFETY: as above.
            if unsafe { SetEvent(self.others) } == 0 {
                return Err(Error::last_os_error());
            }
            self.waits(way)
        }
    }

    fn ended(over: u32) -> Result<()> {
        match over {
            WAIT_FAILED => Err(Error::last_os_error()),
            WAIT_TIMEOUT => Err(Error::other("the other process does not answer")),
            _ => Ok(()),
        }
    }

    /// With `processors`, the calling thread runs on these alone.
    fn runs_on(processors: usize) -> Result<()> {
        // SAFETY: the calling thread's own handle.
        if processors != 0 && unsafe { SetThreadAffinityMask(GetCurrentThread(), processors) } == 0
        {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    fn rounds(paused: bool) -> usize {
        FIRST + if paused { PAUSED } else { ROUNDS }
    }

    /// The other process: it wakes the first one as often as that wakes it.
    fn answers(run: &str, way: Way, processors: usize, count: usize) -> Result<()> {
        runs_on(processors)?;
        let events = Events::of(run, true)?;
        events.waits(way)?;
        for _ in 1..count {
            events.wakes_and_waits(way)?;
        }
        // SAFETY: as above.
        unsafe { SetEvent(events.others) };
        Ok(())
    }

    fn row(name: &str, way: Way, processors: usize, paused: bool) -> Result<()> {
        let run = format!("dsx-handover-{}", std::process::id());
        let count = rounds(paused);
        let which = WAYS.iter().position(|(it, _)| *it == way).unwrap_or(0);
        let events = Events::of(&run, false)?;
        let mut other = Command::new(std::env::current_exe()?)
            .args([
                &run,
                &which.to_string(),
                &processors.to_string(),
                &count.to_string(),
            ])
            .spawn()?;
        let mut took = Vec::with_capacity(count);
        for _ in 0..count {
            if paused {
                std::thread::sleep(Duration::from_millis(3));
            }
            let began = Instant::now();
            events.wakes_and_waits(way)?;
            took.push(began.elapsed().as_nanos() as f64 / 1000.0);
        }
        other.wait()?;
        let mut took = took.split_off(FIRST);
        took.sort_by(f64::total_cmp);
        let at = |part: usize| took[took.len() * part / 100];
        println!(
            "{name:<28} {:<16} {:<10} {:>8.2} {:>8.2} {:>8.2}",
            if processors == 0 {
                "as placed"
            } else {
                "one processor"
            },
            if paused { "pauses" } else { "at once" },
            at(10),
            at(50),
            at(90)
        );
        Ok(())
    }

    pub fn main() -> Result<()> {
        let said: Vec<String> = std::env::args().skip(1).collect();
        if let [run, which, processors, count] = &said[..] {
            let number = |text: &String| text.parse::<usize>().map_err(Error::other);
            let way = WAYS[number(which)?].0;
            return answers(run, way, number(processors)?, number(count)?);
        }
        println!(
            "{:<28} {:<16} {:<10} {:>8} {:>8} {:>8}",
            "way", "threads", "rounds", "10 %", "50 %", "90 %"
        );
        for paused in [false, true] {
            for processors in [0, 1 << 2] {
                for (way, name) in WAYS {
                    std::thread::scope(|scope| {
                        (scope.spawn(|| {
                            runs_on(processors).and_then(|()| row(name, way, processors, paused))
                        }))
                        .join()
                        .unwrap_or_else(|_| Err(Error::other("a row was not measured")))
                    })?;
                }
            }
        }
        Ok(())
    }
}

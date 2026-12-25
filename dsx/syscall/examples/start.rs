//! What a host process with a compartment costs to start on this Windows computer, by its parts:
//! the host's own part, what the libraries of the hypervisor add, and the partition. Run it on a
//! quiet computer in release mode:
//!
//!   cargo build --release -p dsx-syscall --examples
//!   target/release/examples/start [another program ...]
//!
//! A program named behind it is started with no input, as a guest process's own program is, which
//! ends then. It takes about half a minute and leaves nothing behind.
//!
//! A partition is made for as many processors as it may ever have, long before most of them are.
//! So the table has it for several counts, once as a process's first and once as a later one, and
//! with as many processes at it at the same time as a shell script or a boot has.

#[cfg(not(windows))]
fn main() {
    eprintln!("this measures the start of a process on Windows");
}

#[cfg(windows)]
fn main() {
    windows::main()
}

#[cfg(windows)]
mod windows {
    use std::io::{Read, Result};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
    use windows_sys::Win32::System::Hypervisor::{
        WHvCreatePartition, WHvCreateVirtualProcessor, WHvDeletePartition,
        WHvPartitionPropertyCodeProcessorCount, WHvSetPartitionProperty, WHvSetupPartition,
        WHV_PARTITION_HANDLE,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, DETACHED_PROCESS,
    };

    const ROUNDS: usize = 40;
    /// How many processors a partition is made for. The last is what a compartment asks for.
    const COUNTS: [u32; 6] = [1, 2, 8, 22, 64, 240];

    pub fn main() {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        match (arguments.iter().map(String::as_str)).collect::<Vec<_>>()[..] {
            ["!nothing"] => {}
            ["!partition", count] => partitions(count.parse().expect("a count"), 1),
            ["!partitions", count] => partitions(count.parse().expect("a count"), ROUNDS),
            ["!started"] => started(),
            _ => table(&arguments).expect("the measurement"),
        }
    }

    fn table(programs: &[String]) -> Result<()> {
        let own = std::env::current_exe()?;
        let nothing = own.with_file_name("nothing.exe");
        println!("microseconds                                       10th/100   median   90th/100");
        let mut started: Vec<(String, PathBuf, &[&str])> = Vec::new();
        if nothing.exists() {
            started.push(("a program with no libraries".into(), nothing, &[]));
        }
        started.push((
            "one with the hypervisor's".into(),
            own.clone(),
            &["!nothing"],
        ));
        for program in programs {
            let name = Path::new(program).file_name().unwrap_or_default();
            let name = name.to_string_lossy().into_owned();
            started.push((name, program.into(), &[]));
        }
        for at_once in [1, 4, 8] {
            println!("{at_once} at the same time:");
            let mut took = vec![[const { Vec::new() }; 3]; started.len()];
            // In turns, so that whatever else the computer does meets all of them alike.
            for _ in 0..ROUNDS.div_ceil(at_once) {
                for ((_, program, arguments), took) in started.iter().zip(&mut took) {
                    for times in several(at_once, || lived(program, arguments))? {
                        for (all, one) in took.iter_mut().zip(times) {
                            all.push(one);
                        }
                    }
                }
            }
            for ((name, ..), [call, life, all]) in started.iter().zip(took) {
                tell(&format!("  {name}: CreateProcess"), call);
                tell("    from its creation to its end", life);
                tell("    from the call until its end was heard", all);
            }
        }

        println!("a partition, for so many processors:");
        for count in COUNTS {
            let count = count.to_string();
            let mut first = [const { Vec::new() }; 5];
            for _ in 0..ROUNDS / 2 {
                let said = said_by(&own, &["!partition", &count])?;
                steps_of(&said, &mut first);
            }
            tell_steps(&format!("  {count}, a process's first"), first);
            let mut later = [const { Vec::new() }; 5];
            steps_of(&said_by(&own, &["!partitions", &count])?, &mut later);
            tell_steps(&format!("  {count}, one after another in a process"), later);
        }
        for at_once in [4, 8] {
            let mut steps = [const { Vec::new() }; 5];
            for _ in 0..ROUNDS.div_ceil(at_once) {
                for said in several(at_once, || said_by(&own, &["!partition", "240"]))? {
                    steps_of(&said, &mut steps);
                }
            }
            tell_steps(&format!("  240, {at_once} processes at once"), steps);
        }

        println!("a process that makes its partition as its first act, from its creation on:");
        let mut said = [const { Vec::new() }; 2];
        for _ in 0..ROUNDS {
            let one = said_by(&own, &["!started"])?;
            for (all, one) in said.iter_mut().zip(numbers(&one)) {
                all.push(one);
            }
        }
        let [main, made] = said;
        tell("  its main", main);
        tell("  its partition and one processor are there", made);
        Ok(())
    }

    /// Does `one` on `count` threads that begin together.
    fn several<T: Send>(count: usize, one: impl Fn() -> Result<T> + Sync) -> Result<Vec<T>> {
        let begin = std::sync::Barrier::new(count);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..count)
                .map(|_| {
                    scope.spawn(|| {
                        begin.wait();
                        one()
                    })
                })
                .collect();
            (threads.into_iter())
                .map(|thread| thread.join().expect("a thread that measures"))
                .collect()
        })
    }

    fn start(program: &Path, arguments: &[&str], output: Stdio) -> Result<Child> {
        Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS)
            .spawn()
    }

    /// The call that starts `program`, its life as the host has it, and all until its end was
    /// heard.
    fn lived(program: &Path, arguments: &[&str]) -> Result<[Duration; 3]> {
        let began = Instant::now();
        let mut child = start(program, arguments, Stdio::null())?;
        let call = began.elapsed();
        child.wait()?;
        let all = began.elapsed();
        let [made, ended] = times(child.as_raw_handle().cast())?;
        Ok([call, since(made, ended), all])
    }

    fn said_by(program: &Path, arguments: &[&str]) -> Result<String> {
        let mut child = start(program, arguments, Stdio::piped())?;
        let mut said = String::new();
        if let Some(output) = &mut child.stdout {
            output.read_to_string(&mut said)?;
        }
        child.wait()?;
        Ok(said)
    }

    fn numbers(line: &str) -> impl Iterator<Item = Duration> + '_ {
        (line.split_whitespace())
            .filter_map(|number| number.parse().ok())
            .map(Duration::from_nanos)
    }

    fn steps_of(said: &str, steps: &mut [Vec<Duration>; 5]) {
        for line in said.lines() {
            for (all, one) in steps.iter_mut().zip(numbers(line)) {
                all.push(one);
            }
        }
    }

    fn tell_steps(what: &str, steps: [Vec<Duration>; 5]) {
        println!("{what}");
        let names = [
            "WHvCreatePartition",
            "the count of processors",
            "WHvSetupPartition",
            "WHvCreateVirtualProcessor",
            "WHvDeletePartition",
        ];
        for (name, took) in names.into_iter().zip(steps) {
            tell(&format!("    {name}"), took);
        }
    }

    fn tell(what: &str, mut took: Vec<Duration>) {
        took.sort();
        if took.is_empty() {
            println!("{what:<50} nothing was measured");
            return;
        }
        let at = |tenth: usize| took[(took.len() * tenth / 10).min(took.len() - 1)].as_micros();
        println!("{what:<50} {:>8} {:>8} {:>10}", at(1), at(5), at(9));
    }

    /// When the process was made, and when it ended if it has.
    fn times(process: HANDLE) -> Result<[u64; 2]> {
        let mut times = [FILETIME::default(); 4];
        let [made, ended, kernel, user] = &mut times;
        // SAFETY: the caller's process handle is open, and the call fills what it is given.
        if unsafe { GetProcessTimes(process, made, ended, kernel, user) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok([number(made), number(ended)])
    }

    fn number(time: &FILETIME) -> u64 {
        u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
    }

    /// Between two of the host's times, which count 100 nanoseconds.
    fn since(from: u64, to: u64) -> Duration {
        Duration::from_nanos(to.saturating_sub(from) * 100)
    }

    fn now() -> u64 {
        let mut now = FILETIME::default();
        // SAFETY: the call fills what it is given.
        unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
        number(&now)
    }

    /// Ends this program with what the host said when a call of the hypervisor's fails.
    fn check(call: &str, code: i32) {
        assert!(code >= 0, "{call} failed with {code:#x}");
    }

    /// One partition for `count` processors, with its first, and the time of each step.
    fn partition(count: u32) -> (WHV_PARTITION_HANDLE, [Duration; 4]) {
        let mut handle: WHV_PARTITION_HANDLE = 0;
        let mut last = Instant::now();
        let mut step = || {
            let now = Instant::now();
            now - std::mem::replace(&mut last, now)
        };
        // SAFETY: the calls take the handle and a plain value that lives across them.
        unsafe {
            check("WHvCreatePartition", WHvCreatePartition(&mut handle));
            let made = step();
            let property = WHvPartitionPropertyCodeProcessorCount;
            let value = (&raw const count).cast();
            check(
                "WHvSetPartitionProperty",
                WHvSetPartitionProperty(handle, property, value, size_of::<u32>() as u32),
            );
            let counted = step();
            check("WHvSetupPartition", WHvSetupPartition(handle));
            let set_up = step();
            check(
                "WHvCreateVirtualProcessor",
                WHvCreateVirtualProcessor(handle, 0, 0),
            );
            (handle, [made, counted, set_up, step()])
        }
    }

    fn partitions(count: u32, rounds: usize) {
        for _ in 0..rounds {
            let (handle, steps) = partition(count);
            let last = Instant::now();
            // SAFETY: the partition is this function's own, and nothing runs in it.
            check("WHvDeletePartition", unsafe { WHvDeletePartition(handle) });
            for step in steps.into_iter().chain([last.elapsed()]) {
                print!("{} ", step.as_nanos());
            }
            println!();
        }
    }

    fn started() {
        let main = now();
        let (handle, _) = partition(240);
        let made = now();
        // SAFETY: a handle of this process to itself, which is always open.
        let [born, _] = times(unsafe { GetCurrentProcess() }).expect("this process's times");
        println!(
            "{} {}",
            since(born, main).as_nanos(),
            since(born, made).as_nanos()
        );
        // SAFETY: as in partitions().
        check("WHvDeletePartition", unsafe { WHvDeletePartition(handle) });
    }
}

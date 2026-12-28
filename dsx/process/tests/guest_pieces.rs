//! Programs of a guest that wait for a piece of their system that is not on the host's disk yet, in a real kernel:
//! what one that waits holds up, what becomes of one whose piece never comes, and of one that the host ends as it
//! waits. On Windows and macOS the kernel's code runs in the programs' own host processes, so there it is the
//! kernel in a program's process that waits.
//!
//! They need a kernel image, and on Linux the kernel's program with a static host process beside it, as
//! `guest_linux.rs` does:
//!
//! ```text
//! DSX_TEST_KERNEL_IMAGE=<vmlinux> DSX_TEST_PROCESS_KERNEL=target/release/dsx-process-kernel \
//!     cargo test -p dsx-process --test guest_pieces -- --ignored --test-threads=1
//! ```
//!
//! Without the second variable it is the kernel's program that this build made.
#![cfg(all(
    any(windows, target_os = "linux", target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

mod first_files;
mod program;

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use dsx_files::bytes::Bytes;
#[cfg(any(windows, target_os = "linux"))]
use dsx_files::folder::Waits;
use dsx_files::folder::{Bringing, Offered, Reconnects};
use dsx_files::image::erofs::{About, Kind, Writer};
use dsx_files::pieces::{Pieces, Sums, PIECE};
use dsx_process::link_listener::{Carries, LinkListener};
use program::{elf, number, Steps, BASE, HEADERS, STATUS, WRONG};

/// What every file is full of.
const FILLED: u8 = 0x5a;

/// Where each file of [`system_disk`] has the page that [`reads`] reads: in the middle of its three
/// pieces, so that no other file has a part of that piece.
const IN_THE_MIDDLE: u64 = 96 << 10;
/// The files, in the order they are on the disk, whose first block is the superblock's.
const SLOW: u64 = 0;
const FIRST: u64 = 1;
const SECOND: u64 = 2;
const BROKEN: u64 = 3;
const NAMES: [&str; 4] = ["slow", "first", "second", "broken"];

/// The piece of the disk that is only one file's.
fn piece_of(file: u64) -> u64 {
    (4096 + file * 3 * PIECE + IN_THE_MIDDLE) / PIECE
}

/// The pieces of a file that no program here reads: some four megabytes.
#[cfg(target_os = "linux")]
const UNREAD: std::ops::Range<u64> = 13..75;

/// An EROFS with four files of three pieces each, full of [`FILLED`], and a longer one that is only there.
fn system_disk() -> Vec<u8> {
    let mut disk = std::io::Cursor::new(Vec::new());
    let mut writer = Writer::new(&mut disk).unwrap();
    let size = 3 * PIECE;
    for name in NAMES {
        let about = About {
            mode: 0o644,
            ..About::default()
        };
        let data = &mut std::io::repeat(FILLED).take(size);
        let kind = Kind::File { size, data };
        writer.add(name.as_bytes(), about, kind).unwrap();
    }
    let size = 64 * PIECE;
    let data = &mut std::io::repeat(FILLED).take(size);
    let about = About {
        mode: 0o644,
        ..About::default()
    };
    writer
        .add(b"unread", about, Kind::File { size, data })
        .unwrap();
    writer.finish().unwrap();
    disk.into_inner()
}

/// The computer has no connection, for the piece of "slow".
static AWAY: AtomicBool = AtomicBool::new(false);

/// Where the disk comes from. The piece of "first" comes once that of "slow" is asked for, and that of
/// "slow" only once "second" is: a program that waits for one with a lock that the other needs never ends.
struct InOrder {
    disk: Vec<u8>,
    asked: Mutex<BTreeSet<u64>>,
    more: Condvar,
}

impl Bytes for InOrder {
    fn read(&self, at: u64, into: &mut [u8]) -> std::io::Result<()> {
        let piece = at / PIECE;
        let mut asked = self.asked.lock().unwrap();
        asked.insert(piece);
        self.more.notify_all();
        // Nobody is there to say it in any order.
        if piece == piece_of(SLOW) && AWAY.load(Ordering::SeqCst) {
            return Err(std::io::ErrorKind::NetworkUnreachable.into());
        }
        let after = [(FIRST, SLOW), (SLOW, SECOND)];
        for (_, before) in after.iter().filter(|(file, _)| piece_of(*file) == piece) {
            while !asked.contains(&piece_of(*before)) {
                asked = self.more.wait(asked).unwrap();
            }
        }
        drop(asked);
        if piece == piece_of(BROKEN) {
            return Err(std::io::ErrorKind::ConnectionReset.into());
        }
        self.disk.read(at, into)
    }
}

/// What the programs below begin with.
struct Begun {
    data: Vec<u8>,
    steps: Steps,
    tenth: u64,
}

const HERE: u64 = -100i64 as u64;
const PAGE: u64 = 4096;
const AT: u64 = 0x1000_0000;
/// How "a new process" is said to clone(): SIGCHLD.
const PROCESS: u64 = 17;
/// CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD
const THREAD: u64 = 0x1_0f00;
const EIO: i64 = 5;

fn page(index: u64) -> u64 {
    AT + index * PAGE
}

fn put(data: &mut Vec<u8>, bytes: &[u8]) -> u64 {
    let at = BASE + HEADERS + data.len() as u64;
    data.extend(bytes);
    data.resize(data.len().next_multiple_of(8), 0);
    at
}

/// The program has the disk mounted, the file `n` open as `3 + n`, and four new pages at [`AT`].
fn begun() -> Begun {
    let mut data = Vec::new();
    let tenth = [0u64.to_le_bytes(), 100_000_000u64.to_le_bytes()].concat();
    let tenth = put(&mut data, &tenth);
    let (folder, disk) = (put(&mut data, b"/pieces\0"), put(&mut data, b"/disk\0"));
    let (kind, options) = (put(&mut data, b"erofs\0"), put(&mut data, b"dax=always\0"));
    let files = NAMES.map(|name| put(&mut data, format!("/pieces/{name}\0").as_bytes()));

    let mut steps = Steps::default();
    // To read and write, private, anonymous and at that address.
    steps.call(number::MMAP, &[AT, 4 * PAGE, 3, 0x32, u64::MAX, 0]);
    steps.expect(AT, 20);
    steps.call(number::MKDIRAT, &[HERE, folder, 0o755]);
    steps.expect(0, 21);
    steps.call(number::MKNODAT, &[HERE, disk, 0o060_600, 259 << 8]);
    steps.expect(0, 22);
    // MS_RDONLY
    steps.call(number::MOUNT, &[disk, folder, kind, 1, options]);
    steps.expect(0, 23);
    // The first descriptors after the three the program has.
    for (descriptor, file) in (3..).zip(files) {
        steps.call(number::OPENAT, &[HERE, file, 0, 0]);
        steps.expect(descriptor, 24);
    }
    Begun { data, steps, tenth }
}

impl Begun {
    /// Has the page of `file` at `at`, to read and shared.
    fn map(&mut self, file: u64, at: u64, step: u64) {
        let map = [at, PAGE, 1, 0x11, 3 + file, IN_THE_MIDDLE];
        self.steps.call(number::MMAP, &map);
        self.steps.expect(at, step);
    }

    fn end(mut self) -> Vec<u8> {
        self.steps.call(number::EXIT_GROUP, &[STATUS.into()]);
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        let entry = self.data.len() as u64;
        self.data.extend(self.steps.0);
        elf(&self.data, entry)
    }
}

/// Reads eight bytes of `file` to `to`, and finds `result`.
fn reads(steps: &mut Steps, file: u64, to: u64, result: i64, step: u64) {
    steps.call(number::PREAD64, &[3 + file, to, 8, IN_THE_MIDDLE]);
    steps.expect(result as u64, step);
}

/// A thread touches a page of "slow", which the program has as its memory, while the first one reads the other
/// files and gets new memory. Then "broken" does not come.
fn beside_program() -> Vec<u8> {
    let mut it = begun();
    let (slow, came, to) = (page(16), page(0), page(1));
    it.map(SLOW, slow, 25);
    let tenth = it.tenth;
    let steps = &mut it.steps;
    steps.write(came, 0);
    let mut thread = Steps::default();
    thread.read(slow);
    thread.expect(FILLED.into(), 40);
    thread.write(came, 1);
    thread.call(number::EXIT, &[0]);
    steps.call(number::CLONE, &[THREAD, 0, 0, 0, 0]);
    steps.branch(0, true, &thread);
    reads(steps, FIRST, to, 8, 26);
    // The thread waits for its page now. This one gets new memory, for which it needs the lock of the
    // memory that both have alone.
    steps.call(number::MMAP, &[page(32), PAGE, 3, 0x32, u64::MAX, 0]);
    steps.expect(page(32), 27);
    steps.write(page(32), 1);
    steps.read(came);
    steps.expect(0, 28);
    reads(steps, SECOND, to, 8, 29);
    let mut looked = Steps::default();
    looked.call(number::NANOSLEEP, &[tenth, 0]);
    looked.read(came);
    steps.until(1, &looked);
    reads(steps, BROKEN, to, -EIO, 30);
    it.end()
}

/// A new process touches a page of "broken", which it has as its memory, and gets SIGBUS for it. The program
/// goes on.
fn broken_program() -> Vec<u8> {
    let mut it = begun();
    let broken = page(16);
    it.map(BROKEN, broken, 25);
    let steps = &mut it.steps;
    let mut child = Steps::default();
    child.read(broken);
    child.call(number::EXIT_GROUP, &[123]);
    steps.call(number::CLONE, &[PROCESS, 0, 0, 0, 0]);
    steps.branch(0, true, &child);
    steps.call(number::WAIT4, &[u64::MAX, page(0), 0, 0]);
    steps.read(page(0));
    steps.expect(7, 31);
    reads(steps, SECOND, page(1), 8, 32);
    it.end()
}

/// What a program says once the process it made is about to wait.
const WAITS: &str = "the new process is about to wait for a piece";

/// A new process computes for a while, says [`WAITS`] and then waits for "slow": as it reads it, or as it
/// touches it as its memory. Once the host ended that one the program finds nothing in its way: "slow" comes.
#[cfg(any(windows, target_os = "linux"))]
fn ended_program(by_touch: bool) -> Vec<u8> {
    let mut it = begun();
    let text = format!("{WAITS}\n");
    let text_at = put(&mut it.data, text.as_bytes());
    let slow = page(16);
    it.map(SLOW, slow, 25);
    let steps = &mut it.steps;
    let mut child = Steps::default();
    child.computes(1 << 30);
    child.call(number::WRITE, &[1, text_at, text.len() as u64]);
    match by_touch {
        true => child.read(slow),
        false => child.call(number::PREAD64, &[3 + SLOW, page(2), 8, IN_THE_MIDDLE]),
    }
    child.call(number::EXIT_GROUP, &[123]);
    steps.call(number::CLONE, &[PROCESS, 0, 0, 0, 0]);
    steps.branch(0, true, &child);
    steps.call(number::WAIT4, &[u64::MAX, page(0), 0, 0]);
    // By the signal, and not by itself.
    steps.read(page(0));
    steps.expect(9, 33);
    reads(steps, SECOND, page(1), 8, 34);
    reads(steps, SLOW, page(1), 8, 35);
    steps.read(slow);
    steps.expect(FILLED.into(), 36);
    it.end()
}

/// The program has a page of "second" as its memory, and says [`WAITS`].
fn has_second() -> (Begun, u64) {
    let mut it = begun();
    let text = format!("{WAITS}\n");
    let text_at = put(&mut it.data, text.as_bytes());
    let second = page(16);
    it.map(SECOND, second, 25);
    it.steps.read(second);
    it.steps.expect(FILLED.into(), 41);
    it.steps
        .call(number::WRITE, &[1, text_at, text.len() as u64]);
    (it, second)
}

/// Finds in the page of "second" at `second`, and in what is read of the file, what is there, whatever the host does
/// with the piece. The numbers of a round's steps have a hundred more for each round: 1242 is step 42 of the twelfth.
fn finds_second(steps: &mut Steps, second: u64, round: u64) {
    let to = page(1);
    steps.read(second);
    steps.expect(FILLED.into(), round * 100 + 42);
    steps.write(to, 0);
    reads(steps, SECOND, to, 8, round * 100 + 43);
    steps.read(to);
    steps.expect(FILLED.into(), round * 100 + 44);
}

/// Looks at "second" fifty times, and sleeps for a tenth of a second before each.
fn going_program() -> Vec<u8> {
    let (mut it, second) = has_second();
    for round in 1..=50 {
        it.steps.call(number::NANOSLEEP, &[it.tenth, 0]);
        finds_second(&mut it.steps, second, round);
    }
    it.end()
}

/// Looks at "second" without a rest until the host has "broken" be there, for which it looks after every hundred
/// rounds.
fn going_program_without_rest() -> Vec<u8> {
    let (mut it, second) = has_second();
    let mut again = Steps::default();
    for round in 1..=100 {
        finds_second(&mut again, second, round);
    }
    again.call(number::PREAD64, &[3 + BROKEN, page(1), 8, IN_THE_MIDDLE]);
    it.steps.until(8, &again);
    it.end()
}

/// Runs `program` as the first of a guest whose disk comes a piece at a time. `waits` is called with the kernel's
/// process once the program said [`WAITS`]. Returns the disk's file.
fn run(
    name: &str,
    program: &[u8],
    waits: impl FnOnce(u32, &Arc<Bringing>) + Send + 'static,
) -> Arc<Pieces> {
    run_in(&std::env::temp_dir(), name, program, "", |_| (), waits)
}

/// The same with the disk's file in a folder in `place`, where `more` are words that name other disks there.
/// `begins` is called with who brings the pieces before the kernel starts.
fn run_in(
    place: &Path,
    name: &str,
    program: &[u8],
    more: &str,
    begins: impl FnOnce(&Arc<Bringing>),
    waits: impl FnOnce(u32, &Arc<Bringing>) + Send + 'static,
) -> Arc<Pieces> {
    // A socket's path is short on every host.
    let scratch = std::env::temp_dir().join(format!("dsx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let folder = place.join(format!("dsx-{name}-{}-system", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let disk = system_disk();
    let sums = Sums::of(&mut &disk[..]).unwrap();
    let pieces = Arc::new(Pieces::make(&folder.join("system.erofs"), sums).unwrap());
    let from = Arc::new(InOrder {
        disk,
        asked: Mutex::default(),
        more: Condvar::new(),
    });
    let offered = Arc::new(Offered::new());
    // The host says once how it is, and then no more.
    let reconnects: Reconnects = Box::new(|tell| {
        tell(!AWAY.load(Ordering::SeqCst));
        Ok(Box::new(()))
    });
    let by = Bringing::with_connection(Arc::clone(&pieces), from, reconnects);
    begins(&by);
    offered.bring("system", "/system.erofs", Arc::clone(&by));
    offered.lend("system", &folder).unwrap();
    let place = match cfg!(windows) {
        true => format!(r"\\.\pipe\dsx-{name}-{}", std::process::id()),
        false => scratch.join("place").display().to_string(),
    };
    let mut listener = LinkListener::bind(&place, Carries::Bytes, None).unwrap();
    let serves = Arc::clone(&offered);
    std::thread::spawn(move || {
        while let Ok(connection) = listener.accept_passing() {
            let serves = Arc::clone(&serves);
            std::thread::spawn(move || serves.serve(connection));
        }
    });

    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").map_or_else(
        || env!("CARGO_BIN_EXE_dsx-process-kernel").into(),
        PathBuf::from,
    );
    let files = scratch.join("first.cpio");
    std::fs::write(&files, first_files::with_init(program)).unwrap();
    let mut run = Command::new(kernel)
        .arg("--first-files")
        .arg(&files)
        .args(["--offered", &place])
        .arg(image)
        .arg(format!("hosted_disk=spare=system/system.erofs {more}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the kernel's process did not start");
    let number = run.id();
    let (mut out, mut errors) = (run.stdout.take().unwrap(), run.stderr.take().unwrap());
    let told = std::thread::spawn(move || {
        let mut told = Vec::new();
        let _ = errors.read_to_end(&mut told);
        told
    });
    let (send, ended) = channel();
    std::thread::spawn(move || {
        let (mut said, mut some, mut waits) = (Vec::new(), [0; 4096], Some(waits));
        while let Ok(count @ 1..) = out.read(&mut some) {
            said.extend(&some[..count]);
            if said.windows(WAITS.len()).any(|it| it == WAITS.as_bytes()) {
                if let Some(waits) = waits.take() {
                    let by = Arc::clone(&by);
                    std::thread::spawn(move || waits(number, &by));
                }
            }
        }
        let _ = send.send(said);
    });
    let said = ended.recv_timeout(Duration::from_secs(120));
    let _ = run.kill();
    let said = said.unwrap_or_else(|_| ended.recv().unwrap());
    let said = String::from_utf8_lossy(&said);
    let told = told.join().unwrap();
    println!("{said}\n{}", String::from_utf8_lossy(&told));
    let _ = run.wait();
    offered.end();
    if let Some((_, step)) = said.lines().find_map(|line| line.split_once(WRONG)) {
        // The program ends with what it found taken from 0 (`Steps::fail`), as the kernel says in turn.
        let ended = said.split_once("exitcode=0x").map(|(_, rest)| rest);
        let ended = ended.and_then(|rest| u32::from_str_radix(rest.get(..8)?, 16).ok());
        match ended.map(|status| (status >> 8) as u8) {
            Some(status) => panic!(
                "{WRONG}{step}: it found {:#04x}, or it was error {status}",
                status.wrapping_neg()
            ),
            None => panic!("{WRONG}{step}, and the kernel did not say what it ended with"),
        }
    }
    let end = format!(
        "Attempted to kill init! exitcode=0x{:08x}",
        u32::from(STATUS) << 8
    );
    assert!(said.contains(&end), "the program did not come to its end");
    let _ = std::fs::remove_dir_all(scratch);
    let _ = std::fs::remove_dir_all(folder);
    pieces
}

#[test]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
fn x_fr36_a_thread_that_waits_for_a_piece_holds_up_nothing_and_one_that_does_not_come_is_an_error()
{
    let pieces = run("beside", &beside_program(), |_, _| ());
    // Nothing came that nobody read.
    let here = pieces.here();
    for file in [SLOW, FIRST, SECOND] {
        assert!(here.has(piece_of(file)));
    }
    assert!(!here.has(piece_of(BROKEN)) && !here.has(piece_of(SLOW) + 1));
}

#[test]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
fn x_fr36_a_program_whose_memory_does_not_come_gets_a_signal_and_no_other_does() {
    let pieces = run("broken", &broken_program(), |_, _| ());
    assert!(!pieces.has(piece_of(BROKEN)));
}

/// The user closes a program that waits for a connection, as it reads the piece and as it has it in its memory.
#[test]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
#[cfg(any(windows, target_os = "linux"))]
fn x_fr37_a_program_that_waits_for_a_connection_is_told_of_and_ends_when_the_user_closes_it() {
    for (name, by_touch) in [("closed-reads", false), ("closed-touches", true)] {
        AWAY.store(true, Ordering::SeqCst);
        let told = Arc::new(Mutex::new(Vec::new()));
        let begins = |by: &Arc<Bringing>| {
            let (of, told) = (Arc::downgrade(by), Arc::clone(&told));
            by.on_waits(move |what| {
                let by = of.upgrade().unwrap();
                match &what {
                    Waits::Begins(waiter) => by.close(waiter.number),
                    Waits::Ends(_) => {
                        // The piece comes from now on, for the one that made it.
                        AWAY.store(false, Ordering::SeqCst);
                        by.try_again();
                    }
                    Waits::StillAway => {}
                }
                told.lock().unwrap().push(what);
            });
        };
        let place = std::env::temp_dir();
        run_in(
            &place,
            name,
            &ended_program(by_touch),
            "",
            begins,
            |_, _| (),
        );
        let told = told.lock().unwrap();
        let [Waits::Begins(waiter), Waits::Ends(ended)] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(waiter.number, *ended);
        assert!(!waiter.at_terminal && !waiter.name.is_empty());
        println!("it was {waiter:?}");
    }
}

/// Ends the host process below the kernel's that computed longest: the one that waits by now.
#[cfg(any(windows, target_os = "linux"))]
fn end_who_waits(kernel: u32) {
    // It is in the kernel by then. Before that its thread would find out by itself.
    std::thread::sleep(Duration::from_secs(1));
    let all = host::processes();
    let parent = |of: u32| all.iter().find(|it| it.0 == of).map(|it| it.1);
    let below = |mut process: u32| {
        // As deep as a guest's processes are made, so that a number that was given again ends.
        for _ in 0..8 {
            match parent(process) {
                Some(it) if it == kernel => return true,
                Some(it) => process = it,
                None => return false,
            }
        }
        false
    };
    let busiest = (all.iter())
        .filter(|it| below(it.0))
        .max_by_key(|it| host::time(it.0));
    let busiest = busiest.expect("the guest has processes").0;
    println!("host process {busiest} is ended");
    host::end(busiest);
}

#[cfg(target_os = "linux")]
mod host {
    fn stat(process: u32) -> Option<Vec<String>> {
        let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
        // The name may have any sign in it.
        let words = stat.rsplit_once(')')?.1.split_whitespace();
        Some(words.map(str::to_owned).collect())
    }

    /// Every process and its parent.
    pub fn processes() -> Vec<(u32, u32)> {
        let all = std::fs::read_dir("/proc").unwrap();
        all.filter_map(|it| it.ok()?.file_name().to_str()?.parse().ok())
            .filter_map(|it| Some((it, stat(it)?[1].parse().ok()?)))
            .collect()
    }

    /// The processor time it had.
    pub fn time(process: u32) -> u64 {
        stat(process).map_or(0, |it| it[11].parse().unwrap_or(0))
    }

    pub fn end(process: u32) {
        // SAFETY: a plain call on a process of the kernel's process, which this test started.
        assert_eq!(unsafe { libc::kill(process as i32, libc::SIGKILL) }, 0);
    }
}

#[cfg(windows)]
mod host {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE,
    };

    /// Every process and its parent.
    pub fn processes() -> Vec<(u32, u32)> {
        let mut all = Vec::new();
        // SAFETY: each entry says its own size, and the list is closed once it was read.
        unsafe {
            let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            assert_ne!(list, INVALID_HANDLE_VALUE);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(list, &mut entry);
            while more != 0 {
                all.push((entry.th32ProcessID, entry.th32ParentProcessID));
                more = Process32NextW(list, &mut entry);
            }
            CloseHandle(list);
        }
        all
    }

    /// The processor time it had.
    pub fn time(process: u32) -> u64 {
        let mut times = [FILETIME::default(); 4];
        let [made, ended, kernel, user] = &mut times;
        // SAFETY: a handle that is closed once it was asked, and room for four times.
        unsafe {
            let open = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
            if open.is_null() {
                return 0;
            }
            GetProcessTimes(open, made, ended, kernel, user);
            CloseHandle(open);
        }
        let number =
            |it: FILETIME| u64::from(it.dwHighDateTime) << 32 | u64::from(it.dwLowDateTime);
        number(times[2]) + number(times[3])
    }

    pub fn end(process: u32) {
        // SAFETY: a process of the kernel's process, which this test started.
        unsafe {
            let open = OpenProcess(PROCESS_TERMINATE, 0, process);
            assert!(!open.is_null());
            assert_ne!(TerminateProcess(open, 1), 0);
            CloseHandle(open);
        }
    }
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
fn x_fr36_a_program_that_the_host_ends_as_it_reads_a_piece_leaves_nothing_in_the_way() {
    let pieces = run("ended-read", &ended_program(false), |kernel, _| {
        end_who_waits(kernel)
    });
    assert!(pieces.has(piece_of(SLOW)));
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
fn x_fr36_a_program_that_the_host_ends_as_it_touches_a_piece_leaves_nothing_in_the_way() {
    let pieces = run("ended-touch", &ended_program(true), |kernel, _| {
        end_who_waits(kernel)
    });
    assert!(pieces.has(piece_of(SLOW)));
}

#[test]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
fn x_fr38_a_piece_goes_from_a_program_that_has_it_and_comes_again_as_it_was() {
    let (tell, told) = channel();
    let program = going_program();
    let pieces = run("goes", &program, move |_, by| {
        let piece = piece_of(SECOND);
        // The program has it, so nobody takes it who asks for what is unused.
        let unused = by.leave(&[piece], true).unwrap();
        let mut went = 0;
        for _ in 0..20 {
            went += by.leave(&[piece], false).unwrap().len();
            std::thread::sleep(Duration::from_millis(100));
        }
        tell.send((unused, went)).unwrap();
    });
    let (unused, went) = told.recv().unwrap();
    assert_eq!(unused, [], "a piece in a program's memory is in use");
    assert!(went > 1, "it went {went} times");
    assert!(
        pieces.has(piece_of(SECOND)),
        "the program read it after that"
    );
}

/// As above, where nobody rests in between: the piece is to go at any moment of its coming again. The program goes on
/// until it went often enough to say something.
#[test]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE)"]
fn x_fr38_a_piece_that_is_to_go_just_as_it_comes_is_never_found_empty() {
    const OFTEN: usize = 200;
    let (tell, told) = channel();
    let program = going_program_without_rest();
    run("goes-at-once", &program, move |_, by| {
        let mut went = 0;
        while went < OFTEN {
            match by.leave(&[piece_of(SECOND)], false) {
                Ok(gone) if gone.is_empty() => std::thread::yield_now(),
                Ok(gone) => went += gone.len(),
                // The kernel's process ended before the program was to.
                Err(_) => break,
            }
        }
        // It is there from now on, which the program hears the next time that it reads it.
        let from = (piece_of(BROKEN) * PIECE) as usize;
        let bytes = &system_disk()[from..from + PIECE as usize];
        let ends = by.pieces().put(piece_of(BROKEN), bytes);
        let _ = tell.send((went, ends.is_ok()));
    });
    assert_eq!(told.recv().unwrap(), (OFTEN, true));
}

/// A volume of this computer that is soon full, for as long as this is there.
#[cfg(target_os = "linux")]
struct Small(PathBuf);

#[cfg(target_os = "linux")]
impl Small {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("dsx-small-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        // SAFETY: has no arguments and cannot fail.
        let user = unsafe { libc::getuid() };
        let done = Command::new("sudo")
            .args(["-n", "mount", "-t", "tmpfs", "-o"])
            .arg(format!("size=4500k,mode=700,uid={user}"))
            .arg("tmpfs")
            .arg(&path)
            .status();
        assert!(
            done.is_ok_and(|done| done.success()),
            "a small volume needs `sudo` without a password"
        );
        Self(path)
    }
}

#[cfg(target_os = "linux")]
impl Drop for Small {
    fn drop(&mut self) {
        let _ = Command::new("sudo")
            .args(["-n", "umount", "-l"])
            .arg(&self.0)
            .status();
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Writes a megabyte to a disk that has none of it yet, each part for good before the next. All of it is written,
/// or, when `fails`, there is no room for the last. The files of the other disk are there as before.
///
/// A write that fails goes to the disk itself. Linux says of one that went by the page cache of a disk only that
/// it was not written (EIO), whatever the disk said.
#[cfg(target_os = "linux")]
fn writing_program(fails: bool) -> Vec<u8> {
    const ENOSPC: i64 = 28;
    const PART: u64 = 4 * PAGE;
    // O_RDWR | O_DSYNC
    const HOW: u64 = 0x1002;
    // O_DIRECT
    const PAST_THE_CACHE: u64 = if cfg!(target_arch = "x86_64") {
        0x4000
    } else {
        0x1_0000
    };
    let mut it = begun();
    let disk = put(&mut it.data, b"/written\0");
    let steps = &mut it.steps;
    // Its piece comes while there is room for it.
    reads(steps, SECOND, page(1), 8, 50);
    steps.write(page(0), 1);
    // The second disk that the kernel's command line names.
    steps.call(number::MKNODAT, &[HERE, disk, 0o060_600, 259 << 8 | 1]);
    steps.expect(0, 51);
    let how = if fails { HOW | PAST_THE_CACHE } else { HOW };
    steps.call(number::OPENAT, &[HERE, disk, how, 0]);
    let open = 3 + NAMES.len() as u64;
    steps.expect(open, 52);
    let count = (1 << 20) / PART;
    for part in 0..count {
        steps.call(number::PWRITE64, &[open, AT, PART, part * PART]);
        if !fails {
            steps.expect(PART, 53);
        }
    }
    if fails {
        steps.expect(-ENOSPC as u64, 54);
    }
    reads(steps, SECOND, page(1), 8, 55);
    it.end()
}

/// Runs that program where the host's volume has room for the pieces that nobody reads, or for what it writes.
/// Returns how often room was asked for, and whether those pieces are there still.
#[cfg(target_os = "linux")]
fn write_on_a_full_volume(name: &str, are_kept: bool) -> (usize, bool) {
    let small = Small::new(name);
    let asked = Arc::new(Mutex::new(0));
    let begins = {
        let asked = Arc::clone(&asked);
        move |by: &Arc<Bringing>| {
            let unread: Vec<u64> = UNREAD.collect();
            by.get_now(&unread).unwrap();
            by.pieces().keep(&unread, are_kept).unwrap();
            let of = Arc::downgrade(by);
            by.on_full(move |_| {
                *asked.lock().unwrap() += 1;
                let by = of.upgrade().unwrap();
                !by.leave(&unread, true).unwrap().is_empty()
            });
        }
    };
    let program = writing_program(are_kept);
    // The folder of the other disk's file is the only one that the kernel has, so both are in it.
    let more = "hosted_disk_writable=written=system/written.img";
    let folder = small
        .0
        .join(format!("dsx-{name}-{}-system", std::process::id()));
    let begins = move |by: &Arc<Bringing>| {
        let written = std::fs::File::create(folder.join("written.img")).unwrap();
        written.set_len(4 << 20).unwrap();
        begins(by);
    };
    let pieces = run_in(&small.0, name, &program, more, begins, |_, _| ());
    let asked = *asked.lock().unwrap();
    (asked, pieces.has(UNREAD.start))
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE) and `sudo` for a small volume"]
fn x_nfr11_a_write_on_a_full_volume_has_the_room_of_what_nobody_uses() {
    let (asked, is_there) = write_on_a_full_volume("full", false);
    assert!(
        asked > 0 && !is_there,
        "asked {asked} times; there: {is_there}"
    );
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs a kernel image (DSX_TEST_KERNEL_IMAGE) and `sudo` for a small volume"]
fn x_nfr11_a_write_on_a_full_volume_fails_when_nothing_could_go() {
    let (asked, is_there) = write_on_a_full_volume("full-kept", true);
    assert!(
        asked > 0 && is_there,
        "asked {asked} times; there: {is_there}"
    );
}

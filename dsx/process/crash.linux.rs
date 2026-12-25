//! A program that ends wrongly on Linux: it says so and waits for as long as somebody reads what
//! it prints, and the starter writes a core file of it, with each thread's registers
//! and stack.
//!
//! The host's own core dumps are not used: where they go and whether there are any is the
//! computer's setting (`core_pattern`), and one of a guest's process goes over all the addresses
//! it keeps for the guest.
//!
//! The code of a guest process runs in its host process's memory, which holds no word: that
//! process rings the bell it has from its kernel's process ([`rung`]), which says the line.

use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};

use super::Fallen;
use crate::contain::Contained;

pub(super) const DUMP: Option<&str> = Some("core");
pub(super) const REPORTS: Option<&str> = None;

/// The bell of a guest process whose kernel's process is watched; -1 in any other.
static BELL: AtomicI32 = AtomicI32::new(-1);

/// The signals that end a program for what its own code did.
const SIGNALS: [c_int; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
];

/// The kernel takes some of these signals for its own faults while it runs, and gives those
/// that are not its own to [`crashed`] too.
pub(super) fn follow() {
    dsx_kernel::fault::others_go_to(crashed);
    // SAFETY: zeroed is a valid action, whose fields that matter are set; the handler lives as
    // long as the program.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = taken as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in SIGNALS {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

extern "C" fn taken(signal: c_int, _info: *mut libc::siginfo_t, _context: *mut c_void) {
    crashed(signal);
    // Nobody watches any more: the instruction runs again, and the signal ends the program. One
    // that was sent is sent again.
    // SAFETY: plain values.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        if signal == libc::SIGABRT {
            libc::raise(signal);
        }
    }
}

/// The code is what the program would end with, as [`Contained::wait`] says it.
fn crashed(signal: c_int) {
    super::fall(128 + signal as u32, 0, 0);
}

/// The word stays with the kernel's process.
pub(super) fn for_guests(_word: &'static str) -> &'static str {
    "1"
}

pub(super) fn follow_kernel(_given: &[u8]) {}

/// Has this guest process ring `bell` when it cannot go on, if somebody watches: before
/// [`super::follow_kernel`].
pub(crate) fn rings(bell: c_int) {
    if std::env::var_os(super::GUESTS).is_some() {
        BELL.store(bell, Ordering::Relaxed);
    }
}

/// What the copy a guest process places of itself needs in its environment to do as this one.
pub(crate) fn for_copy() -> Option<String> {
    let given = std::env::var(super::GUESTS).ok()?;
    Some(format!("{}={given}", super::GUESTS))
}

/// The bell to ring, for a handler that uses nothing of the thread's own. -1 for none.
pub(crate) fn bell() -> c_int {
    BELL.load(Ordering::Relaxed)
}

/// The kernel's process heard `count` from the bell of the guest process `process`. A process
/// that cannot go on adds its thread's number in the upper half, which no other ring reaches.
pub(crate) fn rung(process: u32, count: u64) {
    let thread = (count >> 32) as u32;
    if thread == 0 {
        return;
    }
    if let Some(word) = super::STARTER.get() {
        super::say(
            word,
            &Fallen {
                kernel: false,
                process,
                thread,
                code: crate::guest::FAILED as u32,
                exception: 0,
                stack: 0,
            },
        );
    }
}

/// A guest process has no word: it rings, and waits. It ends with its kernel's process at the
/// latest.
pub(super) fn fall_unsaid() {
    let bell = bell();
    if bell < 0 {
        return;
    }
    let ring = u64::from(thread()) << 32;
    // SAFETY: the bell is open for the process's life, and takes eight bytes.
    let heard = unsafe { libc::write(bell, std::ptr::from_ref(&ring).cast(), 8) } == 8;
    if !heard {
        return;
    }
    loop {
        // SAFETY: a plain call.
        unsafe { libc::pause() };
    }
}

pub(super) fn thread() -> u32 {
    // SAFETY: a plain call.
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

pub(super) fn print(line: &[u8]) {
    // SAFETY: the bytes live for the call.
    unsafe { libc::write(1, line.as_ptr().cast(), line.len()) };
}

/// Waits until nobody has the other end of the output.
pub(super) fn wait(_code: u32) {
    let mut output = libc::pollfd {
        fd: 1,
        events: 0,
        revents: 0,
    };
    loop {
        // SAFETY: one descriptor's words, of this frame.
        let done = unsafe { libc::poll(&mut output, 1, -1) };
        if done >= 0 || Error::last_os_error().kind() != ErrorKind::Interrupted {
            return;
        }
    }
}

pub(super) fn end(fallen: &Fallen, kernel: &Contained) -> Result<()> {
    kernel.0.as_its_user(|| {
        let process = found(fallen, kernel)?;
        // SAFETY: plain values. The process waits, so the number is still its own.
        match unsafe { libc::kill(process as libc::pid_t, libc::SIGKILL) } {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    })
}

/// The number this program knows the process by that said its own: only one in the kernel's
/// process's own PID namespace.
fn found(fallen: &Fallen, kernel: &Contained) -> Result<u32> {
    if fallen.kernel {
        return Ok(kernel.id());
    }
    let space = |process: u32| std::fs::read_link(format!("/proc/{process}/ns/pid"));
    let kernels = space(kernel.id())?;
    for entry in std::fs::read_dir("/proc")?.flatten() {
        let Some(process) = (entry.file_name().to_str()).and_then(|name| name.parse().ok()) else {
            continue;
        };
        if space(process).is_ok_and(|space| space == kernels)
            && numbers(process).last() == Some(&fallen.process)
        {
            return Ok(process);
        }
    }
    Err(Error::new(
        ErrorKind::NotFound,
        "the process is not one the kernel's process started",
    ))
}

/// The numbers of a thread or process, from this program's namespace to its own.
fn numbers(task: u32) -> Vec<u32> {
    let status = std::fs::read_to_string(format!("/proc/{task}/status")).unwrap_or_default();
    (status.lines())
        .find_map(|line| line.strip_prefix("NSpid:"))
        .map(|numbers| {
            (numbers.split_ascii_whitespace())
                .filter_map(|n| n.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The registers of a thread, as the host's kernel gives them.
#[cfg(target_arch = "x86_64")]
type Registers = [u64; 27];
#[cfg(target_arch = "aarch64")]
type Registers = [u64; 34];
/// Which of them is the stack pointer.
#[cfg(target_arch = "x86_64")]
const SP: usize = 19;
#[cfg(target_arch = "aarch64")]
const SP: usize = 31;
/// What code may use below its stack pointer.
#[cfg(target_arch = "x86_64")]
const RED: u64 = 128;
#[cfg(target_arch = "aarch64")]
const RED: u64 = 0;
#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = 62;
#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = 183;

/// How much of each stack goes into the dump.
const STACK: u64 = 64 << 10;

/// The kinds of notes a core file has.
const NT_PRSTATUS: u32 = 1;
const NT_AUXV: u32 = 6;
const NT_FILE: u32 = 0x4649_4c45;

/// Threads this program stopped. They go on when it is dropped.
struct Stopped(Vec<(libc::pid_t, Registers)>);

impl Stopped {
    /// Stops every thread of `process`, and reads its registers.
    fn all(process: u32) -> Result<Stopped> {
        let mut stopped = Stopped(Vec::new());
        for task in std::fs::read_dir(format!("/proc/{process}/task"))? {
            let name = task?.file_name();
            let Some(task) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            // A thread the host's kernel waits with for a device does not stop until it is
            // done, and nothing says when: the dump goes without its registers.
            let stat = std::fs::read_to_string(format!("/proc/{process}/task/{task}/stat"));
            let waits = stat.is_ok_and(|stat| {
                (stat.rsplit_once(')')).is_some_and(|(_, state)| state.starts_with(" D"))
            });
            if waits {
                continue;
            }
            // One that ended meanwhile is no loss either.
            if let Some(registers) = stop(task) {
                stopped.0.push((task, registers));
            }
        }
        Ok(stopped)
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        for (task, _) in &self.0 {
            // SAFETY: plain values, for a thread this one stopped.
            unsafe { libc::ptrace(libc::PTRACE_DETACH, *task, 0usize, 0usize) };
        }
    }
}

fn stop(task: libc::pid_t) -> Option<Registers> {
    // SAFETY: plain values.
    if unsafe { libc::ptrace(libc::PTRACE_SEIZE as _, task, 0usize, 0usize) } != 0 {
        return None;
    }
    let mut status = 0;
    // SAFETY: the thread is traced by this one, and the word is this frame's.
    let stopped = unsafe {
        libc::ptrace(libc::PTRACE_INTERRUPT as _, task, 0usize, 0usize) == 0
            && libc::waitpid(task, &mut status, libc::__WALL) == task
            && libc::WIFSTOPPED(status)
    };
    let mut registers = [0; size_of::<Registers>() / 8];
    let mut into = libc::iovec {
        iov_base: registers.as_mut_ptr().cast(),
        iov_len: size_of::<Registers>(),
    };
    // SAFETY: the buffer is as long as said and lives for the call.
    let read = stopped
        && unsafe {
            libc::ptrace(
                libc::PTRACE_GETREGSET as _,
                task,
                NT_PRSTATUS as usize,
                std::ptr::from_mut(&mut into),
            )
        } == 0;
    if !read {
        // SAFETY: plain values.
        unsafe { libc::ptrace(libc::PTRACE_DETACH, task, 0usize, 0usize) };
        return None;
    }
    Some(registers)
}

/// A piece of the process's addresses, as `/proc/<process>/maps` has it.
struct Region {
    start: u64,
    end: u64,
    /// How the host's kernel says its rights.
    rights: String,
    offset: u64,
    file: Option<PathBuf>,
}

fn region(line: &str) -> Option<Region> {
    let mut words = line.splitn(6, ' ');
    let (start, end) = words.next()?.split_once('-')?;
    let number = |text| u64::from_str_radix(text, 16).ok();
    let (start, end) = (number(start)?, number(end)?);
    let rights = words.next()?.to_owned();
    let offset = number(words.next()?)?;
    let file = (words.nth(2))
        .map(str::trim_start)
        .filter(|name| name.starts_with('/'))
        .map(PathBuf::from);
    Some(Region {
        start,
        end,
        rights,
        offset,
        file,
    })
}

/// The program is the user's and may be another's than this one's, so it is that user who looks into
/// it. `into` is open already, whoever may open it.
pub(super) fn dump(fallen: &Fallen, kernel: &Contained, into: &File) -> Result<()> {
    kernel.0.as_its_user(|| write_down(fallen, kernel, into))
}

fn write_down(fallen: &Fallen, kernel: &Contained, into: &File) -> Result<()> {
    let process = found(fallen, kernel)?;
    let mut stopped = Stopped::all(process)?;
    // The thread that fell comes first, as a reader of core files takes the first for it.
    (stopped.0).sort_by_key(|(task, _)| numbers(*task as u32).last() != Some(&fallen.thread));
    let maps = std::fs::read_to_string(format!("/proc/{process}/maps"))?;
    let regions: Vec<Region> = maps.lines().filter_map(region).collect();
    let memory = File::open(format!("/proc/{process}/mem"))?;
    let auxv = std::fs::read(format!("/proc/{process}/auxv")).unwrap_or_default();

    let mut stacks: Vec<(u64, Vec<u8>)> = Vec::new();
    let places = (stopped.0.iter())
        .map(|(_, registers)| registers[SP].saturating_sub(RED))
        .chain([fallen.stack]);
    for at in places {
        let Some(region) = (regions.iter()).find(|region| {
            (region.start..region.end).contains(&at) && region.rights.starts_with('r')
        }) else {
            continue;
        };
        if (stacks.iter()).any(|(start, held)| (*start..start + held.len() as u64).contains(&at)) {
            continue;
        }
        let mut held = vec![0; (region.end - at).min(STACK) as usize];
        if let Ok(read @ 1..) = memory.read_at(&mut held, at) {
            held.truncate(read);
            stacks.push((at, held));
        }
    }

    let mut notes = Vec::new();
    for (task, registers) in &stopped.0 {
        let signal = fallen.code.saturating_sub(128);
        let thread = numbers(*task as u32).last().copied().unwrap_or(0);
        note(&mut notes, NT_PRSTATUS, &status(thread, signal, registers));
    }
    note(&mut notes, NT_AUXV, &auxv);
    note(&mut notes, NT_FILE, &files(&regions));
    drop(stopped);
    write_core(into, &notes, &stacks)
}

/// A thread's `struct elf_prstatus`.
fn status(thread: u32, signal: u32, registers: &Registers) -> Vec<u8> {
    // The fields before the registers, of which a reader needs the signal and the thread.
    let mut status = vec![0; 112];
    status[..4].copy_from_slice(&signal.to_ne_bytes());
    status[12..14].copy_from_slice(&(signal as u16).to_ne_bytes());
    status[32..36].copy_from_slice(&thread.to_ne_bytes());
    for register in registers {
        status.extend(register.to_ne_bytes());
    }
    // No floating point registers, and the structure's end.
    status.extend([0; 8]);
    status
}

/// The files the process's addresses are of, for a reader to find the programs by.
fn files(regions: &[Region]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    const PAGE: u64 = 4096;
    let of_files: Vec<_> = (regions.iter())
        .filter_map(|region| Some((region, region.file.as_ref()?)))
        .collect();
    let mut table = Vec::new();
    let mut names = Vec::new();
    table.extend((of_files.len() as u64).to_ne_bytes());
    table.extend(PAGE.to_ne_bytes());
    for (region, file) in of_files {
        for word in [region.start, region.end, region.offset / PAGE] {
            table.extend(word.to_ne_bytes());
        }
        names.extend(file.as_os_str().as_bytes());
        names.push(0);
    }
    table.extend(names);
    table
}

fn note(notes: &mut Vec<u8>, kind: u32, content: &[u8]) {
    let name = b"CORE\0";
    for word in [name.len() as u32, content.len() as u32, kind] {
        notes.extend(word.to_ne_bytes());
    }
    for part in [&name[..], content] {
        notes.extend(part);
        notes.resize(notes.len().next_multiple_of(4), 0);
    }
}

/// Writes a core file of `notes` and the pieces of memory in `stacks`.
fn write_core(mut into: &File, notes: &[u8], stacks: &[(u64, Vec<u8>)]) -> Result<()> {
    const HEADER: usize = 64;
    const PART: usize = 56;
    const PT_LOAD: u32 = 1;
    const PT_NOTE: u32 = 4;
    let parts = 1 + stacks.len();
    let mut head = Vec::with_capacity(HEADER + PART * parts);
    // The magic, 64 bits, little endian, version 1, and the kind (a core) of this processor's.
    head.extend(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    head.extend(4u16.to_le_bytes());
    head.extend(MACHINE.to_le_bytes());
    head.extend(1u32.to_le_bytes());
    for word in [0u64, HEADER as u64, 0] {
        head.extend(word.to_le_bytes());
    }
    head.extend(0u32.to_le_bytes());
    for half in [HEADER as u16, PART as u16, parts as u16, 0, 0, 0] {
        head.extend(half.to_le_bytes());
    }
    let mut at = (HEADER + PART * parts) as u64;
    let mut part = |kind: u32, rights: u32, address: u64, len: u64, align: u64| {
        head.extend(kind.to_le_bytes());
        head.extend(rights.to_le_bytes());
        for word in [
            at,
            address,
            0,
            len,
            if kind == PT_LOAD { len } else { 0 },
            align,
        ] {
            head.extend(word.to_le_bytes());
        }
        at += len;
    };
    part(PT_NOTE, 0, 0, notes.len() as u64, 4);
    for (address, held) in stacks {
        part(PT_LOAD, 6, *address, held.len() as u64, 1);
    }
    into.write_all(&head)?;
    into.write_all(notes)?;
    for (_, held) in stacks {
        into.write_all(held)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr21_a_threads_record_is_as_long_as_the_hosts_kernel_writes_it() {
        let expected = if cfg!(target_arch = "x86_64") {
            336
        } else {
            392
        };
        assert_eq!(
            status(7, 11, &[0; size_of::<Registers>() / 8]).len(),
            expected
        );
    }

    #[test]
    fn fr21_a_line_of_the_maps_is_read_with_its_file() {
        let line = "7f00-7fff r-xp 00001000 08:01 42                 /usr/lib/a file.so";
        let read = region(line).unwrap();
        assert_eq!(
            (read.start, read.end, read.offset),
            (0x7f00, 0x7fff, 0x1000)
        );
        assert_eq!(read.file, Some(PathBuf::from("/usr/lib/a file.so")));
        let alone = region("7f00-7fff rw-p 00000000 00:00 0 ").unwrap();
        assert_eq!(alone.file, None);
    }
}

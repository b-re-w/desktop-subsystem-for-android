//! Where every thread of a guest's host process, and of this one, stands on the host, for a test
//! build's report of a processor of the kernel's that stands still (`settle-dump`): what its host
//! thread waits in, with the address it waits at, and the addresses of the program's code that are
//! on its stack, for `addr2line` with the program of the same build.
//!
//! It is told by a thread of its own. The host reads another process's memory only while nothing
//! changes that process's map, and that may be just what does not end: whoever ends the process is
//! not to wait for it.

use std::fmt::Write;
use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::FileExt;

/// How much of a stack is looked at, from where the thread is, and how many addresses are told.
const STACK: u64 = 32 << 10;
const MOST: usize = 24;

/// Code of a program: its addresses, and what to take off one for the program's own.
struct Code {
    at: Range<u64>,
    from: u64,
    name: String,
}

/// Tells of the threads of the process `pid`, whose program is at `program`, and of this one's.
pub(crate) fn tell(pid: libc::pid_t, program: Range<u64>) {
    let told = std::thread::Builder::new().name("dsx-tells".into());
    let _ = told.spawn(move || {
        let from = program.start;
        let guest = [Code {
            at: program,
            from,
            name: "dsa-process".into(),
        }];
        let own = std::process::id() as libc::pid_t;
        // The calls first: these need nothing of the process's memory.
        let threads = calls(pid);
        let mine = calls(own);
        stacks(pid, &guest, &threads);
        stacks(own, &code(own), &mine);
    });
}

/// Says what each thread of `pid` is in, and returns where the stack of each is that is in the host.
fn calls(pid: libc::pid_t) -> Vec<(String, u64, u64)> {
    let mut stacks = Vec::new();
    let Ok(threads) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return stacks;
    };
    for thread in threads.flatten() {
        let name = thread.file_name().to_string_lossy().into_owned();
        let read = |what: &str| {
            std::fs::read_to_string(thread.path().join(what))
                .map_or_else(|why| format!("({why})"), |it| it.trim().to_owned())
        };
        let stat = read("stat");
        let state = (stat.rsplit_once(") ")).map_or("?", |(_, rest)| rest.get(..1).unwrap_or("?"));
        let call = read("syscall");
        eprintln!(
            "hosted: {pid}/{name} {} {state} in {} call {call}",
            read("comm"),
            read("wchan"),
        );
        // The last two are the stack pointer and where its code goes on.
        let mut last = call.rsplit(' ').map(|word| {
            word.strip_prefix("0x")
                .and_then(|word| u64::from_str_radix(word, 16).ok())
        });
        if let (Some(Some(at)), Some(Some(stack))) = (last.next(), last.next()) {
            stacks.push((name, at, stack));
        }
    }
    stacks
}

/// Says which addresses of `code` are on each of the stacks of `pid`, the last call first. Some are
/// of calls that returned.
fn stacks(pid: libc::pid_t, code: &[Code], threads: &[(String, u64, u64)]) {
    let Ok(memory) = File::open(format!("/proc/{pid}/mem")) else {
        return;
    };
    let mut bytes = vec![0; STACK as usize];
    for (name, at, stack) in threads {
        let mut said = format!("hosted: {pid}/{name} code");
        let stack = stack - stack % 8;
        // As much as is there.
        let read = memory.read_at(&mut bytes, stack).unwrap_or(0);
        let words = (bytes[..read].chunks_exact(8))
            .map(|word| u64::from_le_bytes(word.try_into().unwrap_or_default()));
        let found = std::iter::once(*at)
            .chain(words)
            .filter_map(|word| Some((word, code.iter().find(|it| it.at.contains(&word))?)));
        for (word, code) in found.take(MOST) {
            let _ = write!(said, " {}+{:#x}", code.name, word - code.from);
        }
        eprintln!("{said}");
    }
}

/// The code that is in the process `pid`, by the files it is of.
fn code(pid: libc::pid_t) -> Vec<Code> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
    // Where each file begins, as its first page is mapped: a program's own addresses are from there.
    let mut first: Option<(String, u64)> = None;
    let mut found = Vec::new();
    for line in maps.lines() {
        let mut words = line.split_whitespace();
        let (Some(range), Some(access)) = (words.next(), words.next()) else {
            continue;
        };
        let mut ends = (range.split('-')).filter_map(|end| u64::from_str_radix(end, 16).ok());
        let (Some(start), Some(end)) = (ends.next(), ends.next()) else {
            continue;
        };
        let name = words.nth(3).unwrap_or("memory").to_owned();
        if first.as_ref().is_none_or(|(known, _)| *known != name) {
            first = Some((name.clone(), start));
        }
        if access.contains('x') {
            let from = first.as_ref().map_or(start, |&(_, from)| from);
            found.push(Code {
                at: start..end,
                from,
                name: name.rsplit('/').next().unwrap_or_default().to_owned(),
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr5_a_thread_that_waits_is_told_of_with_the_code_it_waits_in() {
        let own = std::process::id() as libc::pid_t;
        let code = code(own);
        let here =
            nfr5_a_thread_that_waits_is_told_of_with_the_code_it_waits_in as *const () as u64;
        assert!(code.iter().any(|it| it.at.contains(&here)));
        let (end, ends) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let (says, number) = std::sync::mpsc::channel();
            scope.spawn(move || {
                // SAFETY: a plain question.
                let _ = says.send(unsafe { libc::syscall(libc::SYS_gettid) }.to_string());
                let _ = ends.recv();
            });
            let number = number.recv().unwrap();
            // It is on its way to the wait.
            let (_, at, stack) = loop {
                if let Some(it) = calls(own).into_iter().find(|(name, ..)| *name == number) {
                    break it;
                }
                std::thread::yield_now();
            };
            assert!(at != 0 && stack != 0);
            stacks(own, &code, &[(number, at, stack)]);
            drop(end);
        });
    }
}

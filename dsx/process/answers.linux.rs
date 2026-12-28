//! Who answers names and finds the way through a proxy for a guest process on Linux: another run
//! of the program that the guest process is a run of.
//!
//! The host knows who asks by the program, so the program is the guest process's own, and what
//! filters or routes by it sees both alike. It is not the guest process itself, whose code is the
//! guest's: a resolver opens files and makes connections, which nothing in that process may.
//!
//! [`Answers`] is the kernel's side. It starts the program ([`ANSWERS`]) when a question comes and
//! none runs, and gives it the end of a pipe for each question, over the socket that is its input.
//! It is given nothing else: no memory of the guest's, no channel, no file. The program ([`run`])
//! ends when it has answered everything. It says so first, by taking no more questions, so one
//! that comes then has the next program started.
//!
//! What keeps the guest's code from it is the seccomp filter of the guest's threads. No call that reaches
//! another process is on its list (`ptrace`, `kill`, `tkill`, `tgkill`, `process_vm_readv`,
//! `process_vm_writev`, `pidfd_getfd`, the opening of `/proc/<pid>/mem`), wherever in the process it is
//! made from: it goes to the guest's kernel, which knows no such process ([`dsx_syscall::pass`]). The
//! two threads of a guest process that may do more run none of the guest's code ([`crate::errands`]).

use crate::names;
use crate::priority::Level;
use dsx_kernel::links::{hear, Hearing};
use dsx_syscall::pass::{self, arch_word, bpf, Instruction, Processor, VERDICT_ALLOW};
use std::ffi::c_long;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// What the program is started with to answer.
pub(crate) const ANSWERS: &str = "--answers";

/// The questions one program has the host look at together. More wait in its socket, and what the
/// socket has no room for is refused.
const AT_A_TIME: usize = 64;

/// What the resolver's and the proxies' own calls need, with what they load the first time.
const STACK: usize = 256 << 10;

/// What is asked over a pipe, as the byte that comes with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Question {
    /// Names, for a program that speaks to the server in a stream.
    NamesInStream = 0,
    /// Names, for one that sends datagrams.
    NamesInDatagrams = 1,
    /// The way for a request to a proxy.
    Proxy = 2,
}

/// In the place of a question: what came with it is where the program asks for its sockets
/// ([`crate::contain::host::asks`]).
const SOCKETS: u8 = u8::MAX;

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// Who answers for one guest process.
pub struct Answers {
    program: PathBuf,
    /// The last takes questions, if one does. Those before it finish theirs.
    running: Mutex<Vec<Running>>,
    /// What the guest process has, and who answers for it too.
    level: Mutex<Option<Level>>,
}

/// One run of the program.
struct Running {
    held: Arc<Mutex<Held>>,
    _end: Hearing,
}

struct Held {
    child: Child,
    /// The socket it takes questions from, and the process itself, until it ended.
    open: Option<(OwnedFd, OwnedFd)>,
}

impl Answers {
    /// For a guest process that is a run of `program`. Nothing is started yet.
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            running: Mutex::default(),
            level: Mutex::new(None),
        }
    }

    /// Who answers has the priority of who asks, now and when it starts.
    pub fn give_level(&self, level: Level) {
        *locked(&self.level) = Some(level);
        for one in locked(&self.running).iter() {
            one.give_level(level);
        }
    }

    /// Has `question` answered, and returns the kernel's end of the pipe it goes over, which ends
    /// at once when the program does. [`ErrorKind::WouldBlock`] when more questions wait already
    /// than the program's socket holds.
    pub fn ask(&self, question: Question) -> Result<OwnedFd> {
        let (ours, theirs) = names::pair()?;
        let mut running = locked(&self.running);
        running.retain(|one| !one.ended());
        if let Some(last) = running.last() {
            match last.give(&theirs, question) {
                Ok(()) => return Ok(ours),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Err(error),
                // It takes no more.
                Err(_) => {}
            }
        }
        let next = Running::start(&self.program)?;
        if let Some(level) = *locked(&self.level) {
            next.give_level(level);
        }
        next.give(&theirs, question)?;
        running.push(next);
        Ok(ours)
    }

    /// A descriptor of this process's for the socket that a program told as `handle`
    /// ([`handle`]).
    pub fn fetch(&self, handle: usize) -> Result<usize> {
        let (pid, socket) = (handle >> 32, handle & u32::MAX as usize);
        for one in locked(&self.running).iter() {
            let held = locked(&one.held);
            if held.child.id() as usize != pid {
                continue;
            }
            let (_, process) = held.open.as_ref().ok_or(ErrorKind::NotFound)?;
            // SAFETY: plain values; the result is a new descriptor of this process's, or an error.
            let made =
                unsafe { libc::syscall(libc::SYS_pidfd_getfd, process.as_raw_fd(), socket, 0u32) };
            if made < 0 {
                return Err(Error::last_os_error());
            }
            return Ok(made as usize);
        }
        Err(ErrorKind::NotFound.into())
    }
}

impl Running {
    fn start(program: &PathBuf) -> Result<Self> {
        let (socket, theirs) = names::pair()?;
        // Nothing happens between the fork and the program, so the host makes no copy of this
        // process's map for it.
        if let Some(place) = crate::contain::host::asks::place() {
            // It is the first that the program is told.
            crate::handover::send(&socket, &[SOCKETS], Some(place))?;
        }
        let mut child = Command::new(program)
            .arg(ANSWERS)
            .stdin(Stdio::from(theirs))
            .spawn()?;
        let known = process_of(&child).and_then(|process| Ok((process.try_clone()?, process)));
        let (process, watched) = match known {
            Ok(known) => known,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let held = Arc::new(Mutex::new(Held {
            child,
            open: Some((socket, process)),
        }));
        let ended = held.clone();
        let end = hear(watched, move |_| {
            // The host keeps an ended process until its maker looked.
            let mut held = locked(&ended);
            held.open = None;
            if let Ok(Some(status)) = held.child.try_wait() {
                if !status.success() {
                    eprintln!(
                        "the process {} that asked names for a guest process ended: {status}",
                        held.child.id()
                    );
                }
            }
            false
        });
        match end {
            Ok(end) => Ok(Self { held, _end: end }),
            Err(error) => {
                locked(&held).end();
                Err(error)
            }
        }
    }

    fn give(&self, pipe: &OwnedFd, question: Question) -> Result<()> {
        let held = locked(&self.held);
        let (socket, _) = held.open.as_ref().ok_or(ErrorKind::BrokenPipe)?;
        let sent = crate::handover::send(socket, &[question as u8], Some(pipe.as_raw_fd()));
        sent.map_err(|error| match error.raw_os_error() {
            // More descriptors are on their way than the host lets the user have.
            Some(libc::ETOOMANYREFS) => ErrorKind::WouldBlock.into(),
            _ => error,
        })
    }

    fn give_level(&self, level: Level) {
        // Its number is no other process's as long as nobody waited for its end.
        let mut held = locked(&self.held);
        if matches!(held.child.try_wait(), Ok(None)) {
            let given = crate::priority::give(held.child.id() as libc::pid_t, level);
            if let Err(why) = given {
                eprintln!("who asks names for a guest process could not be made {level:?}: {why}");
            }
        }
    }

    fn ended(&self) -> bool {
        !matches!(locked(&self.held).child.try_wait(), Ok(None))
    }
}

impl Held {
    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Its guest process is gone, or it ended before.
        locked(&self.held).end();
    }
}

fn process_of(child: &Child) -> Result<OwnedFd> {
    // SAFETY: plain values; the result is a new descriptor of this process's.
    let made = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
    if made < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    Ok(unsafe { OwnedFd::from_raw_fd(made as RawFd) })
}

/// What the kernel's process fetches the descriptor `fd` of this process by
/// ([`Answers::fetch`]): it says whose it is too, so that nothing else is taken for it once this
/// process ended.
pub(crate) fn handle(fd: RawFd) -> u64 {
    u64::from(std::process::id()) << 32 | u64::from(fd as u32)
}

/// The questions this process answers now.
struct Open {
    count: Mutex<usize>,
    fewer: Condvar,
}

/// Where the socket goes that questions come over: behind every pipe that one is answered on. The host lets
/// go of what an ended process had from the last number to the first. So whoever finds that a pipe ended
/// with the process finds that it takes no more questions either, and starts another run for the next.
const QUESTIONS_FROM: RawFd = 1000;

/// Moves the program's input there, and returns its number. The input is its output for errors then.
fn questions() -> Result<RawFd> {
    // SAFETY: plain values; the descriptors are the process's own, and no other thread is there.
    unsafe {
        let socket = libc::fcntl(libc::STDIN_FILENO, libc::F_DUPFD_CLOEXEC, QUESTIONS_FROM);
        if socket < 0 || libc::dup2(libc::STDERR_FILENO, libc::STDIN_FILENO) < 0 {
            return Err(Error::last_os_error());
        }
        Ok(socket)
    }
}

/// One of them, for as long as it is, and where the next come from.
struct One(Arc<Open>, RawFd);

impl Drop for One {
    fn drop(&mut self) {
        let mut count = locked(&self.0.count);
        *count -= 1;
        if *count == 0 {
            // Whoever sends another hears that it is not taken. Those sent before still come.
            // SAFETY: plain values.
            unsafe { libc::shutdown(self.1, libc::SHUT_RD) };
        }
        self.0.fewer.notify_one();
    }
}

/// The whole life of the program that answers: it takes the questions that come over its input
/// until it has answered all there are. Returns the status it ends with.
pub(crate) fn run() -> i32 {
    // SAFETY: plain values, before any thread is made.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        // Nothing but its input and outputs is its own, whatever its maker left open.
        libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32);
    }
    let Some(processor) = Processor::this() else {
        return crate::guest::FAILED;
    };
    let questions = match questions() {
        Ok(questions) => questions,
        Err(error) => {
            eprintln!("names cannot be asked for a guest process: {error}");
            return crate::guest::FAILED;
        }
    };
    if let Err(error) = pass::install(&filter(processor), false) {
        eprintln!("names cannot be asked for a guest process: {error}");
        return crate::guest::FAILED;
    }
    let open = Arc::new(Open {
        count: Mutex::new(0),
        fewer: Condvar::new(),
    });
    loop {
        {
            let count = locked(&open.count);
            let _room = (open.fewer.wait_while(count, |count| *count >= AT_A_TIME))
                .unwrap_or_else(|held| held.into_inner());
        }
        // SAFETY: the socket is this process's own, and only this thread reads it.
        let came = unsafe { crate::handover::receive(questions, 3, false) };
        let Some((kind, pipe)) = came else { break };
        if kind[0] == SOCKETS {
            if let Some(place) = pipe {
                // It stays open for as long as the program runs.
                if let Err(error) = crate::contain::host::asks::over(place.into_raw_fd()) {
                    eprintln!("no server is asked for a guest process: {error}");
                }
            }
            continue;
        }
        *locked(&open.count) += 1;
        let one = One(open.clone(), questions);
        let Some(pipe) = pipe else { continue };
        // Where no thread can be made, the pipe ends, and so does the question.
        let _ = std::thread::Builder::new()
            .name("answers".into())
            .stack_size(STACK)
            .spawn(move || {
                let _one = one;
                answer(kind[0], &mut File::from(pipe));
            });
    }
    let count = locked(&open.count);
    let _none = open.fewer.wait_while(count, |count| *count > 0);
    0
}

fn answer(kind: u8, pipe: &mut File) {
    if kind == Question::Proxy as u8 {
        let _ = crate::proxy::find(pipe, crate::proxy::Hand);
    } else {
        names::serve(pipe, kind == Question::NamesInDatagrams as u8);
    }
}

/// The calls of the program that answers, and no other: what the host's resolver and its modules
/// do, which are loaded from files, speak to servers and to the host's services, and what a
/// connection to a proxy takes. There is none to run a program, to reach another process or to
/// change a file. One that is not here fails as on a host that does not have it.
///
/// The container's own filter still holds: whichever refuses is right.
fn filter(processor: Processor) -> Vec<Instruction> {
    const FAILS: u32 = 0x0005_0000 | libc::ENOSYS as u32;
    const REFUSED: u32 = 0x0005_0000 | libc::EACCES as u32;
    const NR: u32 = 0;
    const ARCH: u32 = 4;
    const FLAGS: u32 = 32;
    let load = |at| Instruction::statement(bpf::LD | bpf::W | bpf::ABS, at);
    let ret = |verdict| Instruction::statement(bpf::RET | bpf::K, verdict);
    let equal = |k, jt, jf| Instruction::jump(bpf::JMP | bpf::JEQ | bpf::K, k, jt, jf);
    let mut program = vec![
        load(ARCH),
        equal(arch_word(processor), 1, 0),
        ret(FAILS),
        load(NR),
    ];
    for &number in CALLS {
        program.extend([equal(number as u32, 0, 1), ret(VERDICT_ALLOW)]);
    }
    // openat, to read.
    program.extend([
        equal(libc::SYS_openat as u32, 0, 4),
        load(FLAGS),
        Instruction::jump(bpf::JMP | bpf::JSET | bpf::K, WRITES, 0, 1),
        ret(REFUSED),
        ret(VERDICT_ALLOW),
        ret(FAILS),
    ]);
    program
}

/// What openat() is asked for to change a file or make one.
const WRITES: u32 = (libc::O_WRONLY | libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC) as u32;

const CALLS: &[c_long] = &[
    // Files, descriptors and what waits for them.
    libc::SYS_read,
    libc::SYS_readv,
    libc::SYS_pread64,
    libc::SYS_write,
    libc::SYS_writev,
    libc::SYS_close,
    libc::SYS_lseek,
    libc::SYS_fstat,
    libc::SYS_newfstatat,
    libc::SYS_statx,
    libc::SYS_fstatfs,
    libc::SYS_statfs,
    libc::SYS_faccessat,
    libc::SYS_faccessat2,
    libc::SYS_readlinkat,
    libc::SYS_getdents64,
    libc::SYS_getcwd,
    libc::SYS_fcntl,
    libc::SYS_ioctl,
    libc::SYS_dup,
    libc::SYS_dup3,
    libc::SYS_pipe2,
    libc::SYS_eventfd2,
    libc::SYS_timerfd_create,
    libc::SYS_timerfd_settime,
    libc::SYS_inotify_init1,
    libc::SYS_inotify_add_watch,
    libc::SYS_inotify_rm_watch,
    libc::SYS_epoll_create1,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    libc::SYS_epoll_pwait2,
    libc::SYS_ppoll,
    libc::SYS_pselect6,
    // Connections.
    libc::SYS_socket,
    libc::SYS_socketpair,
    libc::SYS_connect,
    libc::SYS_bind,
    libc::SYS_shutdown,
    libc::SYS_getsockname,
    libc::SYS_getpeername,
    libc::SYS_getsockopt,
    libc::SYS_setsockopt,
    libc::SYS_sendto,
    libc::SYS_sendmsg,
    libc::SYS_sendmmsg,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_recvmmsg,
    // Its own memory and threads.
    libc::SYS_mmap,
    libc::SYS_munmap,
    libc::SYS_mprotect,
    libc::SYS_mremap,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_membarrier,
    libc::SYS_clone,
    libc::SYS_clone3,
    libc::SYS_futex,
    libc::SYS_set_robust_list,
    libc::SYS_rseq,
    libc::SYS_set_tid_address,
    libc::SYS_sched_yield,
    libc::SYS_sched_getaffinity,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sigaltstack,
    libc::SYS_restart_syscall,
    libc::SYS_prctl,
    libc::SYS_exit,
    libc::SYS_exit_group,
    // What it is and where, and the time.
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_getuid,
    libc::SYS_geteuid,
    libc::SYS_getgid,
    libc::SYS_getegid,
    libc::SYS_prlimit64,
    libc::SYS_uname,
    libc::SYS_sysinfo,
    libc::SYS_getrandom,
    libc::SYS_clock_gettime,
    libc::SYS_clock_getres,
    libc::SYS_clock_nanosleep,
    libc::SYS_nanosleep,
    libc::SYS_gettimeofday,
    // The older forms of the calls above, which x86-64 programs still make.
    #[cfg(target_arch = "x86_64")]
    libc::SYS_stat,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_lstat,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_access,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_readlink,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_dup2,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_select,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_epoll_wait,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_arch_prctl,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_time,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr52_who_answers_names_runs_no_program_and_reaches_no_other_process() {
        for refused in [
            libc::SYS_execve,
            libc::SYS_execveat,
            libc::SYS_ptrace,
            libc::SYS_kill,
            libc::SYS_tkill,
            libc::SYS_tgkill,
            libc::SYS_process_vm_readv,
            libc::SYS_process_vm_writev,
            libc::SYS_pidfd_open,
            libc::SYS_pidfd_getfd,
            libc::SYS_pidfd_send_signal,
            libc::SYS_openat,
            libc::SYS_unlinkat,
            libc::SYS_listen,
            libc::SYS_accept4,
        ] {
            assert!(!CALLS.contains(&refused), "call {refused}");
        }
        // Each jump of the filter is over the next few instructions, and the last one ends it.
        let program = filter(Processor::this().unwrap());
        assert_eq!(program.last().unwrap().code, bpf::RET | bpf::K);
        for (at, one) in program.iter().enumerate() {
            if one.code & 7 == bpf::JMP {
                assert!(at + 1 + usize::from(one.jt.max(one.jf)) < program.len());
            }
        }
    }
}

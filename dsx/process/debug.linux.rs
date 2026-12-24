//! A guest thread's breakpoints and watchpoints on Linux: the processor's own, which the host's
//! kernel sets for a thread for whoever may trace it.
//!
//! The thread is traced for the moment that takes: it waits for the guest's kernel then, in the
//! host's code. It is stopped, given the registers, and let go, and Linux keeps them for it until
//! it ends. A breakpoint its code meets raises SIGTRAP on the thread itself, whose handler tells
//! the guest's kernel as of any exception. So a thread nobody debugs costs nothing, and one that is
//! debugged runs at its full speed up to what it meets.
//!
//! Linux has another way, an event of perf's that a program makes for its own thread. Debian and
//! Ubuntu refuse it to programs without privilege (`kernel.perf_event_paranoid`).
//!
//! Inside the host's container no program may trace. The program that started the container does
//! it there ([`ask`]), for the threads of the container's guest processes alone ([`inside`]).

use dsx_kernel::spaces::DEBUG_WORDS;
use std::ffi::CStr;
use std::io::{Error, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;

#[cfg(target_arch = "aarch64")]
#[path = "debug.linuxArm64.rs"]
mod cpu;
#[cfg(target_arch = "x86_64")]
#[path = "debug.linuxX64.rs"]
mod cpu;

#[cfg(test)]
pub(crate) use cpu::watch;
pub(crate) use cpu::{met, stands_at};

/// A thread's debug registers, as the guest's kernel gives them.
pub(crate) type Words = [u64; DEBUG_WORDS];

/// What is done with a thread while it is stopped.
// It lives on the stack of whoever asks, for one question: a box would only add an allocation,
// which a child of fork may not make.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy)]
pub(crate) enum Ask {
    /// How many breakpoints and watchpoints a thread may have: the second in the upper 32 bits.
    /// It is of no thread: whoever answers looks at a process it makes for that.
    Count,
    /// Which breakpoint the thread met last, as the processor's DR6 says it.
    Status,
    /// These are its debug registers from now on.
    Set(Words),
}

/// The longest question: its kind for the program that started the container, what is asked, the
/// thread, and the registers.
pub(crate) const QUESTION_MOST: usize = 6 + DEBUG_WORDS * 8;

impl Ask {
    /// The question of thread `thread` for the program that started the container.
    fn question(&self, thread: u32) -> ([u8; QUESTION_MOST], usize) {
        let mut question = [0; QUESTION_MOST];
        question[0] = dsx_kernel::pressure::DEBUG;
        match self {
            Ask::Count => return (question, 6),
            Ask::Status => question[1] = 1,
            Ask::Set(words) => {
                question[1] = 2;
                for (place, word) in question[6..].chunks_exact_mut(8).zip(words) {
                    place.copy_from_slice(&word.to_le_bytes());
                }
                question[2..6].copy_from_slice(&thread.to_le_bytes());
                return (question, QUESTION_MOST);
            }
        }
        question[2..6].copy_from_slice(&thread.to_le_bytes());
        (question, 6)
    }

    /// The thread and what is asked of it, of a question [`Ask::question`] made; a thread is named
    /// wherever one is meant, and only there. `None` for bytes that are no such question: nothing
    /// but these three can be asked.
    pub(crate) fn of(question: &[u8]) -> Option<(u32, Self)> {
        let thread = u32::from_le_bytes(question.get(2..6)?.try_into().ok()?);
        let ask = match (question[1], question.len()) {
            (0, 6) => Ask::Count,
            (1, 6) => Ask::Status,
            (2, QUESTION_MOST) => {
                let mut words = [0; DEBUG_WORDS];
                for (word, bytes) in words.iter_mut().zip(question[6..].chunks_exact(8)) {
                    *word = u64::from_le_bytes(bytes.try_into().ok()?);
                }
                Ask::Set(words)
            }
            _ => return None,
        };
        ((thread == 0) == matches!(ask, Ask::Count)).then_some((thread, ask))
    }
}

/// Asks `ask` of the guest thread whose host thread is `thread`.
pub(crate) fn ask(thread: u32, ask: &Ask) -> Result<u64> {
    let (question, len) = ask.question(thread);
    match dsx_kernel::pressure::ask_starter(&question[..len]) {
        Some(answer) => answer,
        // The thread is of a process this one started.
        None => stopped(thread, ask, || Ok(())),
    }
}

/// How many breakpoints and watchpoints the host gives a guest's thread: none where it lets
/// nobody trace a program (`kernel.yama.ptrace_scope` of 3, or a security module).
pub(crate) fn count() -> (u8, u8) {
    let (question, len) = Ask::Count.question(0);
    let counts = match dsx_kernel::pressure::ask_starter(&question[..len]) {
        Some(answer) => answer,
        None => counted(),
    };
    match counts {
        Ok(counts) => (
            u8::try_from(counts as u32).unwrap_or(u8::MAX),
            u8::try_from(counts >> 32).unwrap_or(u8::MAX),
        ),
        Err(why) => {
            eprintln!("the guest has no hardware breakpoints, as the host gives none: {why}");
            (0, 0)
        }
    }
}

/// The answer to [`Ask::Count`], of a process made for it, which ends with this: this process may
/// trace it as it may a guest's.
pub(crate) fn counted() -> Result<u64> {
    // SAFETY: the child only waits, for the signal that ends it or its parent's end.
    let child = unsafe { libc::fork() };
    match child {
        -1 => return Err(Error::last_os_error()),
        // SAFETY: plain calls; nothing else runs in the child.
        0 => unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
            loop {
                libc::pause();
            }
        },
        _ => {}
    }
    let answer = stopped(child as u32, &Ask::Count, || Ok(()));
    let mut status = 0;
    // SAFETY: the child is this function's own, and no longer traced.
    unsafe {
        libc::kill(child, libc::SIGKILL);
        while libc::waitpid(child, &mut status, 0) < 0
            && Error::last_os_error().raw_os_error() == Some(libc::EINTR)
        {}
    }
    answer
}

/// A plain request of ptrace's for `thread`.
fn trace(request: libc::c_uint, thread: u32, address: usize, data: usize) -> Result<()> {
    // SAFETY: the callers' requests take no pointer, or one to their own frames.
    let done = unsafe {
        libc::ptrace(
            request as _,
            thread as libc::pid_t,
            address as *mut libc::c_void,
            data as *mut libc::c_void,
        )
    };
    if done == -1 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Stops `thread`, asks `ask` of it and lets it go on as it was. `is_it` looks at the thread once
/// it cannot go any more, and nothing is done to one it refuses. Only plain calls: it runs in a
/// child of fork too.
fn stopped(thread: u32, ask: &Ask, is_it: impl FnOnce() -> Result<()>) -> Result<u64> {
    trace(libc::PTRACE_SEIZE as _, thread, 0, 0)?;
    let answer = is_it()
        .and_then(|()| trace(libc::PTRACE_INTERRUPT as _, thread, 0, 0))
        .and_then(|()| wait_stopped(thread))
        .and_then(|()| cpu::asked(thread, ask));
    match trace(libc::PTRACE_DETACH as _, thread, 0, 0) {
        Ok(()) => answer,
        Err(why) => answer.and(Err(why)),
    }
}

/// The program of a guest process, as the program that starts the container has it.
static GUEST_PROGRAM: OnceLock<Box<[u8]>> = OnceLock::new();

/// Has [`inside`] answer for the threads of processes that run `program`. The program that starts
/// the container says it before it does; until then nobody's thread is traced.
pub(crate) fn guests_run(program: &Path) {
    let _ = GUEST_PROGRAM.set(program.as_os_str().as_bytes().into());
}

/// Asks `ask` of the thread `thread` of a guest process of this container, in a process of the
/// program that started it which joined the container's namespaces: numbers are the container's.
///
/// The number comes from inside the container, so it is taken for nothing: the host's kernel says
/// what the thread is ([`Folder::is_a_guests`]), before it is traced and once more while it is, as
/// a number may have gone to another thread in between. Only plain calls: it runs in a child of
/// fork.
pub(crate) fn inside(thread: u32, ask: &Ask) -> Result<u64> {
    /// The kernel's process: the first of the container's PID namespace.
    const KERNEL: u32 = 1;
    let folder = Folder::of(thread)?;
    let program = GUEST_PROGRAM.get().map_or(&[][..], |program| program);
    let is_it = || folder.is_a_guests(KERNEL, program);
    is_it()?;
    stopped(thread, ask, is_it)
}

/// A thread's folder in `/proc`, which stays that thread's: once the thread is gone, nothing can
/// be read there, whoever has its number.
struct Folder(OwnedFd);

impl Folder {
    fn of(thread: u32) -> Result<Self> {
        let mut path = [0u8; 24];
        let _ = write!(&mut path[..], "/proc/{thread}");
        let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC;
        // SAFETY: the path ends in a zero byte, as the number has ten digits at most.
        let fd = unsafe { libc::open(path.as_ptr().cast(), flags) };
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: made just now, and this value's own.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// Whether the thread is one of a guest process of the kernel whose process is `kernel`: of a
    /// process that one started, never of its own, and one that runs `program` ([`runs_program`]).
    /// Anything else is refused.
    fn is_a_guests(&self, kernel: u32, program: &[u8]) -> Result<()> {
        let mut text = [0u8; 4096];
        let status = read_at(self.0.as_raw_fd(), c"status", &mut text)?;
        let process = number(status, b"Tgid:");
        let parent = number(status, b"PPid:");
        let mut runs = [0u8; libc::PATH_MAX as usize];
        let runs = link_at(self.0.as_raw_fd(), c"exe", &mut runs)?;
        let mut kernels = [0u8; libc::PATH_MAX as usize];
        let kernels = link_at(Self::of(kernel)?.0.as_raw_fd(), c"exe", &mut kernels)?;
        if process.is_none_or(|it| it == kernel)
            || parent != Some(kernel)
            || !runs_program(runs, kernels, program)
        {
            return Err(Error::from_raw_os_error(libc::EPERM));
        }
        Ok(())
    }
}

/// Whether `runs`, a process's program as its `exe` names it, is the guest processes' `program`:
/// that very file, or the one of its name in the folder of the kernel's program `kernels`, which is
/// how a folder that a link leads to is told from the way that was given. One replaced while it
/// runs, as an update does, has a word after its name.
fn runs_program(runs: &[u8], kernels: &[u8], program: &[u8]) -> bool {
    let runs = runs.strip_suffix(b" (deleted)").unwrap_or(runs);
    let folder = |path: &[u8]| path.iter().rposition(|&byte| byte == b'/').map(|at| at + 1);
    let name = &program[folder(program).unwrap_or(0)..];
    let Some(beside) = folder(kernels) else {
        return false;
    };
    !name.is_empty()
        && (runs == program
            || runs
                .strip_prefix(&kernels[..beside])
                .is_some_and(|it| it == name))
}

/// The number of the line `name` of a thread's `status`.
fn number(status: &[u8], name: &[u8]) -> Option<u32> {
    let line = status
        .split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(name))?;
    std::str::from_utf8(line).ok()?.trim().parse().ok()
}

/// The start of the file `name` of `folder`, as much as `into` has room for.
fn read_at<'a>(folder: RawFd, name: &CStr, into: &'a mut [u8]) -> Result<&'a [u8]> {
    // SAFETY: a name that ends in its zero byte.
    let fd = unsafe { libc::openat(folder, name.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: room of the size given.
    let got = unsafe { libc::read(fd.as_raw_fd(), into.as_mut_ptr().cast(), into.len()) };
    if got < 0 {
        return Err(Error::last_os_error());
    }
    Ok(&into[..got as usize])
}

/// Where the link `name` of `folder` leads.
fn link_at<'a>(folder: RawFd, name: &CStr, into: &'a mut [u8]) -> Result<&'a [u8]> {
    // SAFETY: a name that ends in its zero byte, and room of the size given.
    let got =
        unsafe { libc::readlinkat(folder, name.as_ptr(), into.as_mut_ptr().cast(), into.len()) };
    if got < 0 {
        return Err(Error::last_os_error());
    }
    Ok(&into[..got as usize])
}

/// Waits until `thread` stands where it was interrupted. A signal that reaches it before that is
/// given to it.
fn wait_stopped(thread: u32) -> Result<()> {
    /// `PTRACE_EVENT_STOP`: the stop the interruption asked for.
    const EVENT_STOP: i32 = 128;
    loop {
        let mut status = 0;
        // SAFETY: `status` is this frame's own.
        if unsafe { libc::waitpid(thread as libc::pid_t, &mut status, libc::__WALL) } < 0 {
            let why = Error::last_os_error();
            if why.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(why);
        }
        if !libc::WIFSTOPPED(status) {
            return Err(Error::from_raw_os_error(libc::ESRCH));
        }
        if status >> 16 == EVENT_STOP {
            return Ok(());
        }
        let signal = libc::WSTOPSIG(status) as usize;
        trace(libc::PTRACE_CONT as _, thread, 0, signal)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_question_of_a_threads_registers_reads_back_as_it_was_asked() {
        let words = std::array::from_fn(|index| 0x1234_5678_9abc_0000 + index as u64);
        let (question, len) = Ask::Set(words).question(77);
        let read = Ask::of(&question[..len]);
        assert!(matches!(read, Some((77, Ask::Set(read))) if read == words));
        // The count is of no thread, whichever is named.
        let (question, len) = Ask::Count.question(5);
        assert!(matches!(Ask::of(&question[..len]), Some((0, Ask::Count))));
        let (question, len) = Ask::Status.question(5);
        assert!(matches!(Ask::of(&question[..len]), Some((5, Ask::Status))));
        // Cut short, longer, of a thread that is not meant or missing, and of another kind.
        assert!(Ask::of(&question[..5]).is_none());
        assert!(Ask::of(&[question.as_slice(), &[0]].concat()).is_none());
        assert!(Ask::of(&[3, 0, 1, 0, 0, 0]).is_none());
        assert!(Ask::of(&[3, 1, 0, 0, 0, 0]).is_none());
        assert!(Ask::of(&[3, 3, 1, 0, 0, 0]).is_none());
        assert!(Ask::of(&[3, 9, 1, 0, 0, 0]).is_none());
    }

    #[test]
    fn fr49_only_a_thread_of_a_guest_process_is_traced_for_the_guests_kernel() {
        let refused = |thread: u32, kernel: u32, name: &[u8]| {
            let is_it = Folder::of(thread).and_then(|it| it.is_a_guests(kernel, name));
            is_it.err().map(|why| why.raw_os_error())
        };
        // This test is the kernel's process here, and its child runs the same program, so that is
        // the one beside it.
        let own = std::process::id();
        let program = std::env::current_exe().unwrap();
        let name = program.file_name().unwrap().as_encoded_bytes();
        // SAFETY: the child only waits, for the signal that ends it or its parent's end.
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            // SAFETY: plain calls; nothing else runs in the child.
            unsafe {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
                loop {
                    libc::pause();
                }
            }
        }
        let child = child as u32;
        let a_guests = refused(child, own, name);
        let another_program = refused(child, own, b"another");
        let another_kernels = refused(child, child, name);
        let folder = Folder::of(child).unwrap();
        // SAFETY: the child is this test's own.
        unsafe {
            libc::kill(child as i32, libc::SIGKILL);
            libc::waitpid(child as i32, std::ptr::null_mut(), 0);
        }
        assert_eq!(a_guests, None);
        assert_eq!(another_program, Some(Some(libc::EPERM)));
        assert_eq!(another_kernels, Some(Some(libc::EPERM)));
        // Its number may be another's now, and its folder is still its own.
        assert!(folder.is_a_guests(own, name).is_err());
        // The kernel's own process, by its first thread and by another.
        // SAFETY: plain call.
        let thread = unsafe { libc::gettid() } as u32;
        assert_eq!(refused(own, own, name), Some(Some(libc::EPERM)));
        assert_eq!(refused(thread, own, name), Some(Some(libc::EPERM)));
    }

    #[test]
    fn fr49_a_guest_process_runs_the_program_the_subsystem_named() {
        let kernel = b"/opt/dsa/dsa-kernel";
        let given = |program: &'static [u8]| move |runs: &[u8]| runs_program(runs, kernel, program);
        // Also where the way that was given goes through a link.
        for program in [&b"/opt/dsa/dsa-process"[..], b"/link/dsa/dsa-process"] {
            let is_it = given(program);
            assert!(is_it(b"/opt/dsa/dsa-process"));
            assert!(is_it(b"/opt/dsa/dsa-process (deleted)"));
            assert!(!is_it(b"/opt/dsa/dsa-kernel"));
            assert!(!is_it(b"/opt/dsa/dsa-processes"));
            assert!(!is_it(b"/tmp/dsa-process"));
            assert!(!is_it(b"dsa-process"));
        }
        // One the service named elsewhere is that file, or its name beside the kernel's program.
        assert!(given(b"/usr/libexec/guest")(b"/usr/libexec/guest"));
        // Nobody said which it is yet.
        assert!(!given(b"")(b"/opt/dsa/dsa-process"));
        assert!(!given(b"")(b"/opt/dsa/"));
        assert!(!given(b"")(b""));
    }

    /// What the watched child writes, and where its handler counts and says what it met.
    static WATCHED: [std::sync::atomic::AtomicU64; 2] =
        [const { std::sync::atomic::AtomicU64::new(0) }; 2];

    #[test]
    fn fr49_a_watchpoint_given_to_a_thread_raises_sigtrap_on_it_once_it_is_let_go() {
        extern "C" fn trapped(_: i32, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
            /// `TRAP_HWBKPT`
            const HARDWARE: i32 = 4;
            // SAFETY: the handler's own siginfo; the child ends here.
            unsafe { libc::_exit(if (*info).si_code == HARDWARE { 7 } else { 8 }) };
        }
        if count() == (0, 0) {
            eprintln!("not run: this host lets no program trace another");
            return;
        }
        let mut gate = [0; 2];
        // SAFETY: `gate` has room for both ends.
        assert_eq!(unsafe { libc::pipe(gate.as_mut_ptr()) }, 0);
        // SAFETY: the child makes plain calls alone, and ends.
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            // SAFETY: plain calls on what was made before.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = trapped as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO;
                libc::sigaction(libc::SIGTRAP, &action, std::ptr::null_mut());
                libc::alarm(30);
                let mut byte = 0u8;
                libc::read(gate[0], std::ptr::from_mut(&mut byte).cast(), 1);
                WATCHED[0].store(1, std::sync::atomic::Ordering::SeqCst);
                libc::_exit(9);
            }
        }
        // The other word is not watched, and the wait on the pipe goes on through the stop.
        let words = cpu::watch(WATCHED[0].as_ptr() as u64);
        stopped(child as u32, &Ask::Set(words), || Ok(())).expect("the registers were not taken");
        let mut status = 0;
        // SAFETY: the pipe and the child are this test's own.
        unsafe {
            assert_eq!(libc::write(gate[1], [1u8].as_ptr().cast(), 1), 1);
            assert_eq!(libc::waitpid(child, &mut status, 0), child);
        }
        assert!(libc::WIFEXITED(status), "{status:#x}");
        assert_eq!(
            libc::WEXITSTATUS(status),
            7,
            "the watchpoint did not stop it"
        );
    }
}

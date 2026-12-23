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
//! it there ([`ask`]), for threads of the container alone.

use dsx_kernel::spaces::DEBUG_WORDS;
use std::io::{Error, Result};

#[cfg(target_arch = "aarch64")]
#[path = "debug.linuxArm64.rs"]
mod cpu;
#[cfg(target_arch = "x86_64")]
#[path = "debug.linuxX64.rs"]
mod cpu;

pub(crate) use cpu::{met, stands_at};

/// A thread's debug registers, as the guest's kernel gives them.
pub(crate) type Words = [u64; DEBUG_WORDS];

/// What is done with a thread while it is stopped.
#[derive(Clone, Copy)]
pub(crate) enum Ask {
    /// How many breakpoints and watchpoints a thread may have: the second in the upper 32 bits.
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
        question[2..6].copy_from_slice(&thread.to_le_bytes());
        match self {
            Ask::Count => question[1] = 0,
            Ask::Status => question[1] = 1,
            Ask::Set(words) => {
                question[1] = 2;
                for (place, word) in question[6..].chunks_exact_mut(8).zip(words) {
                    place.copy_from_slice(&word.to_le_bytes());
                }
                return (question, QUESTION_MOST);
            }
        }
        (question, 6)
    }

    /// The thread and what is asked of it, of a question [`Ask::question`] made. `None` for bytes
    /// that are none.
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
        (thread != 0).then_some((thread, ask))
    }
}

/// Asks `ask` of the guest thread whose host thread is `thread`.
pub(crate) fn ask(thread: u32, ask: &Ask) -> Result<u64> {
    let (question, len) = ask.question(thread);
    match dsx_kernel::pressure::ask_starter(&question[..len]) {
        Some(answer) => answer,
        None => stopped(thread, ask),
    }
}

/// How many breakpoints and watchpoints the host gives a guest's thread: none where it lets
/// nobody trace a program (`kernel.yama.ptrace_scope` of 3, or a security module).
pub(crate) fn count() -> (u8, u8) {
    // Outside a container the thread is one of a process made for this, which this one may trace
    // as it may a guest's. Inside, the program that started it looks at the asking thread.
    // SAFETY: plain call.
    let own = unsafe { libc::gettid() } as u32;
    let (question, len) = Ask::Count.question(own);
    let counts = match dsx_kernel::pressure::ask_starter(&question[..len]) {
        Some(answer) => answer,
        None => of_a_child(&Ask::Count),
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

/// Asks `ask` of a process made for it, which ends with this.
fn of_a_child(ask: &Ask) -> Result<u64> {
    // SAFETY: the child only waits, for the signal that ends it.
    let child = unsafe { libc::fork() };
    match child {
        -1 => return Err(Error::last_os_error()),
        0 => loop {
            // SAFETY: plain call; nothing else runs in the child.
            unsafe { libc::pause() };
        },
        _ => {}
    }
    let answer = stopped(child as u32, ask);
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

/// Stops `thread`, asks `ask` of it and lets it go on as it was. Only plain calls: it runs in a
/// child of fork too.
pub(crate) fn stopped(thread: u32, ask: &Ask) -> Result<u64> {
    trace(libc::PTRACE_SEIZE as _, thread, 0, 0)?;
    let answer = trace(libc::PTRACE_INTERRUPT as _, thread, 0, 0)
        .and_then(|()| wait_stopped(thread))
        .and_then(|()| cpu::asked(thread, ask));
    match trace(libc::PTRACE_DETACH as _, thread, 0, 0) {
        Ok(()) => answer,
        Err(why) => answer.and(Err(why)),
    }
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
        let (question, len) = Ask::Count.question(5);
        assert!(matches!(Ask::of(&question[..len]), Some((5, Ask::Count))));
        let (question, len) = Ask::Status.question(5);
        assert!(matches!(Ask::of(&question[..len]), Some((5, Ask::Status))));
        // Cut short, longer, of no thread, and of another kind.
        assert!(Ask::of(&question[..5]).is_none());
        assert!(Ask::of(&[question.as_slice(), &[0]].concat()).is_none());
        assert!(Ask::of(&[3, 0, 0, 0, 0, 0]).is_none());
        assert!(Ask::of(&[3, 9, 1, 0, 0, 0]).is_none());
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
        stopped(child as u32, &Ask::Set(words)).expect("the registers were not taken");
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

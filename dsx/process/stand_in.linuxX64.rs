//! The process beside an app that finishes the kernel's work in the app's compartment.
//!
//! Where the guest's kernel runs in every app's compartment, it does its work on the app's own host
//! thread. The host may end that process or have it stand still at any instruction, also while the
//! kernel holds a lock or has changed half of its data. The app's other programs would then wait for
//! ever.
//!
//! So each app's process starts one more process as it begins ([`beside`]), which shares its memory
//! and sleeps. The kernel's process is the parent of both. When the app has ended or stopped in the
//! kernel's code, the kernel's process wakes the one beside it ([`StandIn::go_on`]), which runs the
//! same virtual processor on, with every register it had, until the thread would be back in its own
//! code. KVM lets it, since it has the memory the compartment was made in, and that memory stays for
//! as long as one of the two processes is there.
//!
//! The sleep is a stop (`SIGSTOP`) that the process gives itself, and it is woken by `SIGCONT`. The
//! kernel's process so hears by one and the same wait that the work is done and that the process beside
//! was ended itself, and neither side needs memory or a descriptor for it, which the host may not have
//! when an app was ended because there was none.

use dsx_memory::Peer;
use dsx_syscall::compartment::{raw, Compartment, Kept, Processor, Range};
use std::cell::Cell;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::process::Child;

/// What an app's process says of its compartment and of the process beside it, for the kernel's
/// process to have them ([`StandIn::of`]).
pub type Told = [u64; 3];

/// Its name among the host's processes. It is another one than the app's, so that a program that ends
/// every process of the app's name leaves it.
const NAME: &std::ffi::CStr = c"dsx-stand-in";

/// Its stack: a few small functions use it. All of it is there from the start.
const STACK: usize = 16 << 10;
const PAGE: usize = 4096;

struct Shared {
    processor: Processor,
    own: Range,
}

/// Has a process beside this one, which runs the thread of `compartment`. `own` is the memory of the
/// thread's own code here.
///
/// It ends with the thread of the kernel's process that started this one, so that thread is one that
/// stays.
///
/// # Safety
///
/// The compartment, and what is attached to it, stay for as long as this process.
pub unsafe fn beside(compartment: &Compartment, own: Range) -> Result<Told> {
    // SAFETY: a new range anywhere the host chooses.
    let guard = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            PAGE + STACK,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE,
            -1,
            0,
        )
    };
    if guard == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    // SAFETY: the first page of the range above, which then holds none, and which stops a stack that
    // grows too long.
    unsafe {
        libc::madvise(guard, PAGE, libc::MADV_DONTNEED);
        libc::mprotect(guard, PAGE, libc::PROT_NONE);
    }
    let with = Box::into_raw(Box::new(Shared {
        processor: compartment.processor(),
        own,
    }));
    let flags = libc::CLONE_VM | libc::CLONE_PARENT | libc::SIGCHLD;
    // SAFETY: a stack of its own and what it needs, neither of which is freed while it is there.
    let pid = unsafe {
        let top = guard.cast::<u8>().add(PAGE + STACK);
        libc::clone(stand_in, top.cast(), flags, with.cast())
    };
    if pid < 0 {
        let error = Error::last_os_error();
        // SAFETY: nobody was given either of them.
        unsafe {
            drop(Box::from_raw(with));
            libc::munmap(guard, PAGE + STACK);
        }
        return Err(error);
    }
    Ok([
        pid as u64,
        compartment.handle() as u64,
        compartment.page_len() as u64,
    ])
}

/// What the process beside does. It shares the app's memory, the C library's with it, so it makes the
/// host's calls itself, asks for no memory and never panics.
extern "C" fn stand_in(with: *mut libc::c_void) -> libc::c_int {
    // SAFETY: what `beside` gave it, which stays for as long as it is there.
    let with = unsafe { &*with.cast::<Shared>() };
    // SAFETY: calls that change this process alone, with a name that ends in a zero byte.
    let own = unsafe {
        let ends_with_parent = [libc::PR_SET_PDEATHSIG as u64, libc::SIGKILL as u64, 0, 0, 0];
        raw(libc::SYS_prctl, ends_with_parent);
        raw(
            libc::SYS_prctl,
            [libc::PR_SET_NAME as u64, NAME.as_ptr() as u64, 0, 0, 0],
        );
        // A signal to the group of the app's process is not for this one.
        raw(libc::SYS_setsid, [0; 5]);
        raw(libc::SYS_getpid, [0; 5])
    };
    loop {
        // SAFETY: a signal to this process alone. The call comes back once it is woken.
        unsafe { raw(libc::SYS_kill, [own as u64, libc::SIGSTOP as u64, 0, 0, 0]) };
        // How it went is in the processor's page.
        with.processor.finish(with.own);
    }
}

/// How the work of an app's thread went on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Went {
    /// The kernel has nothing left to do for the thread: it would be back in its own code.
    Finished,
    /// The kernel's code left its compartment for something else, which [`Kept::exit_reason`] and
    /// the registers say.
    Elsewhere,
    /// The process beside has been ended too, with this as the host's word of it.
    Ended(i32),
}

/// The process beside an app, as the kernel's process has it.
pub struct StandIn {
    pid: libc::pid_t,
    kept: Kept,
    /// Whether the host has forgotten the process, whose number may be another's then.
    gone: Cell<bool>,
}

impl StandIn {
    /// The one that the app's process `app` started and said this of. Returns once it sleeps.
    pub fn of(app: &Child, [pid, handle, page_len]: Told) -> Result<Self> {
        let vcpu = Peer::of(app)?.fetch(handle as usize)? as RawFd;
        // SAFETY: a descriptor made above that nothing else owns.
        let vcpu = unsafe { OwnedFd::from_raw_fd(vcpu) };
        let stand_in = Self {
            pid: pid as libc::pid_t,
            kept: Kept::of(vcpu, page_len as usize)?,
            gone: Cell::new(false),
        };
        match stand_in.changes()? {
            None => Ok(stand_in),
            Some(status) => Err(Error::other(format!(
                "the process beside an app ended as it began ({status:#x})"
            ))),
        }
    }

    /// The app's processor as it was left.
    pub fn processor(&self) -> &Kept {
        &self.kept
    }

    /// Has it finish the kernel's work of the app's thread, whose process has ended or stands still.
    /// This does not wait for it: the work may need a lock that another app that ended holds, whose
    /// work then has to go on too.
    pub fn go_on(&self) -> Result<()> {
        self.signal(libc::SIGCONT)
    }

    /// Waits until the work that [`StandIn::go_on`] began is done.
    pub fn wait(&self) -> Result<Went> {
        Ok(match self.changes()? {
            Some(status) => Went::Ended(status),
            None if self.kept.state().in_kernel() => Went::Elsewhere,
            None => Went::Finished,
        })
    }

    /// Has the thread leave its compartment where it is, as an interrupt for its processor would.
    /// `thread` is the one of `app` that runs it, which has called [`hears`].
    pub fn interrupt(&self, app: &Child, thread: u32) -> Result<()> {
        self.kept.ask_out();
        // SAFETY: plain numbers; the process is a child that was not waited for.
        match unsafe { libc::syscall(libc::SYS_tgkill, app.id(), thread, SIGNAL) } {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    }

    /// Ends the process, and with it goes what is left of the app's memory. What the app's processor
    /// left stays.
    pub fn end(&self) {
        if self.signal(libc::SIGKILL).is_ok() {
            while matches!(self.changes(), Ok(None)) {}
        }
    }

    fn signal(&self, signal: libc::c_int) -> Result<()> {
        if self.gone.get() {
            return Err(ErrorKind::NotFound.into());
        }
        // SAFETY: a child of this process that it has not waited for.
        match unsafe { libc::kill(self.pid, signal) } {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    }

    /// Waits until it sleeps, or gives how it ended.
    fn changes(&self) -> Result<Option<i32>> {
        let mut status = 0;
        // SAFETY: room for one number.
        while unsafe { libc::waitpid(self.pid, &mut status, libc::WUNTRACED) } < 0 {
            let error = Error::last_os_error();
            if error.kind() != ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if libc::WIFSTOPPED(status) {
            return Ok(None);
        }
        self.gone.set(true);
        Ok(Some(status))
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.end();
    }
}

const SIGNAL: libc::c_int = libc::SIGUSR1;

/// Has a run of this process's compartment end when [`StandIn::interrupt`] asks for it.
pub fn hears() -> Result<()> {
    extern "C" fn nothing(_: libc::c_int) {}
    // SAFETY: zero is a valid value of every field, and the handler does nothing.
    let answer = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = nothing as extern "C" fn(libc::c_int) as usize;
        libc::sigaction(SIGNAL, &action, std::ptr::null_mut())
    };
    match answer {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

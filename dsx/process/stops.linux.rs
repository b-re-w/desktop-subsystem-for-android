//! When a guest process that was told to stop has stopped: one that cannot be killed yet, as the host has
//! no room for another that would keep its memory. The host tells the kernel's process that
//! started it, with a signal (SIGCHLD), and the loop that carries the guest's connections asks which one
//! it was ([`dsx_kernel::links::hear`]): no thread waits for it alone, and nobody asks in between.

use dsx_kernel::links::hear;
use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

type Heard = Box<dyn FnOnce() + Send>;

/// What to call for each process that was told to stop, by its number.
static TOLD: Mutex<BTreeMap<libc::pid_t, Heard>> = Mutex::new(BTreeMap::new());

/// What the signal's handler rings, or -1 while there is none.
static BELL: AtomicI32 = AtomicI32::new(-1);

/// Who heard of this process's children before, and still does.
static BEFORE: OnceLock<libc::sigaction> = OnceLock::new();

fn told() -> MutexGuard<'static, BTreeMap<libc::pid_t, Heard>> {
    TOLD.lock().unwrap_or_else(|held| held.into_inner())
}

/// Hears of this process's children from now on, once one is told to stop.
fn listen() -> Result<()> {
    static LISTENS: Mutex<bool> = Mutex::new(false);
    let mut listens = LISTENS.lock().unwrap_or_else(|held| held.into_inner());
    if *listens {
        return Ok(());
    }
    // SAFETY: plain values; the result is a new descriptor of this process's.
    let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if bell < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    let hearing = hear(unsafe { OwnedFd::from_raw_fd(bell) }, |fd| {
        let mut count = 0u64;
        // SAFETY: eight bytes of this frame's, which an eventfd writes; it waits for nothing.
        unsafe { libc::read(fd, std::ptr::from_mut(&mut count).cast(), 8) };
        look();
        true
    })?;
    BELL.store(bell, Ordering::Release);
    // SAFETY: zeroed is a valid sigaction, and every field that matters is set. The handler makes one
    // call and keeps the error number of what it broke off.
    let set = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        // Known before the first signal that this handler takes.
        libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut action);
        let _ = BEFORE.set(action);
        action = std::mem::zeroed();
        action.sa_sigaction = child as *const () as usize;
        // A processor's thread takes its signals on a stack of its own.
        action.sa_flags = libc::SA_ONSTACK | libc::SA_RESTART | libc::SA_SIGINFO;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGCHLD, &action, std::ptr::null_mut())
    };
    if set != 0 {
        let error = Error::last_os_error();
        BELL.store(-1, Ordering::Release);
        return Err(error);
    }
    // It is heard for as long as this process lasts, and so the handler's number stays the bell's.
    std::mem::forget(hearing);
    *listens = true;
    Ok(())
}

extern "C" fn child(signal: libc::c_int, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let bell: RawFd = BELL.load(Ordering::Acquire);
    let one = 1u64;
    // SAFETY: eight bytes of this frame's; the number is the thread's own to read and write.
    unsafe {
        let error = *libc::__errno_location();
        libc::write(bell, std::ptr::from_ref(&one).cast(), 8);
        *libc::__errno_location() = error;
    }
    let Some(before) = BEFORE.get() else {
        return;
    };
    let handler = before.sa_sigaction;
    if handler == libc::SIG_DFL || handler == libc::SIG_IGN {
        return;
    }
    // SAFETY: the kernel had this address for the handler of this signal, of the kind the flag says.
    unsafe {
        if before.sa_flags & libc::SA_SIGINFO != 0 {
            let handler: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) =
                std::mem::transmute(handler);
            handler(signal, info, context);
        } else {
            let handler: extern "C" fn(libc::c_int) = std::mem::transmute(handler);
            handler(signal);
        }
    }
}

/// Which of those that were told to stop have, or have ended.
fn look() {
    let mut stopped = Vec::new();
    {
        let mut told = told();
        let asked: Vec<libc::pid_t> = told.keys().copied().collect();
        for pid in asked {
            // SAFETY: a zeroed record is valid, and the call writes no more than it. A process that has
            // ended is left to whoever waits for its end.
            let (asked, whose) = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let how = libc::WSTOPPED | libc::WNOHANG;
                let asked = libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, how);
                (asked, info.si_pid())
            };
            if asked != 0 || whose == pid {
                stopped.extend(told.remove(&pid));
            }
        }
    }
    for heard in stopped {
        heard();
    }
}

/// Tells the child `pid` to stop, and calls `heard` once none of its threads runs. A process that ends
/// before that is news of its own.
pub(crate) fn stop(pid: libc::pid_t, heard: Heard) -> Result<()> {
    listen()?;
    told().insert(pid, heard);
    // SAFETY: plain values. The number is the child's until somebody waited for its end.
    unsafe { libc::kill(pid, libc::SIGSTOP) };
    Ok(())
}

/// Nobody waits for `pid` to stop any more.
pub(crate) fn forget(pid: libc::pid_t) {
    told().remove(&pid);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn nfr5_a_process_that_was_told_to_stop_is_heard_to_have() {
        let start = || {
            (Command::new("sleep")
                .arg("600")
                .stdin(Stdio::null())
                .spawn())
            .expect("sleep starts")
        };
        let (mut stops, mut other) = (start(), start());
        let (tell, heard) = mpsc::channel();
        let pid = stops.id() as libc::pid_t;
        stop(pid, Box::new(move || _ = tell.send(()))).unwrap();
        // Another child's end is no news of this one.
        other.kill().unwrap();
        other.wait().unwrap();
        heard
            .recv_timeout(Duration::from_secs(20))
            .expect("nobody said that it stopped");
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        assert!(state.contains(") T "), "it runs: {state}");
        assert!(told().get(&pid).is_none());
        stops.kill().unwrap();
        stops.wait().unwrap();
    }
}

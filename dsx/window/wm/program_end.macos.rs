//! How an app's window program ended on a Mac: a kqueue that hears its end ([`ProgramWatch`]).

use std::time::{Duration, Instant};

use super::End;

/// A kqueue that hears the end of one window program.
#[derive(Debug)]
pub struct ProgramWatch {
    /// The kqueue, or how the end is already known.
    kq: Result<libc::c_int, End>,
    pid: u32,
}

impl ProgramWatch {
    /// Follows the end of process `pid` from now on.
    pub fn follow(pid: u32) -> ProgramWatch {
        ProgramWatch {
            kq: register(pid),
            pid,
        }
    }

    /// How the program ended, waiting at most `wait` for it to end.
    pub fn end(self, wait: Duration) -> End {
        let kq = match &self.kq {
            Ok(kq) => *kq,
            Err(end) => return end.clone(),
        };
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = libc::timespec {
                tv_sec: left.as_secs() as libc::time_t,
                tv_nsec: left.subsec_nanos() as libc::c_long,
            };
            // SAFETY: a zeroed kevent is a valid buffer for one event.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            // SAFETY: waits at most `timeout` for one event on the kqueue this watch owns.
            let got = unsafe { libc::kevent(kq, std::ptr::null(), 0, &mut event, 1, &timeout) };
            if got < 0 {
                let why = std::io::Error::last_os_error();
                if why.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return End::NotFollowed(format!("reading its end failed: {why}"));
            }
            if got == 0 {
                return End::Running;
            }
            if event.flags & libc::EV_ERROR != 0 {
                return End::NotFollowed(format!(
                    "the kernel could not follow it: {}",
                    std::io::Error::from_raw_os_error(event.data as i32)
                ));
            }
            if event.ident == self.pid as usize && event.fflags & libc::NOTE_EXIT != 0 {
                if event.fflags & libc::NOTE_EXITSTATUS == 0 {
                    return End::NotFollowed("the kernel gave no wait status".into());
                }
                return End::Status(event.data as u32);
            }
        }
    }
}

impl Drop for ProgramWatch {
    fn drop(&mut self) {
        if let Ok(kq) = self.kq {
            // SAFETY: the kqueue this watch made, which nothing else holds.
            unsafe { libc::close(kq) };
        }
    }
}

/// A kqueue that posts one event when process `pid` exits, with its wait status; or how
/// its end is known already.
fn register(pid: u32) -> Result<libc::c_int, End> {
    // SAFETY: a plain call that returns a new descriptor or -1.
    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return Err(End::NotFollowed(format!(
            "no kqueue: {}",
            std::io::Error::last_os_error()
        )));
    }
    let change = libc::kevent {
        ident: pid as usize,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT | libc::NOTE_EXITSTATUS,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: one filled change, no events asked back, on the kqueue just made.
    let added = unsafe { libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    if added < 0 {
        let why = std::io::Error::last_os_error();
        // SAFETY: the kqueue made above, which nothing else holds.
        unsafe { libc::close(kq) };
        // No such process: it ended before it could be followed.
        if why.raw_os_error() == Some(libc::ESRCH) {
            return Err(End::GoneBeforeFollowed);
        }
        return Err(End::NotFollowed(format!(
            "the kernel would not follow it: {why}"
        )));
    }
    Ok(kq)
}

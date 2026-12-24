//! How the kernel's process starts a guest process and reaches it.
//!
//! What is the same on every host is here: the process's control channel ([`Control`]), and how
//! a thread is asked for a socket ([`ask_socket`]). How a host starts the
//! process and hands it what it shares with the kernel's process is in that host's file: on
//! Windows, `kernel.mingw.rs`, with `Guest`; on Linux, `kernel.linux.rs`.
//!
//! This file names no host's interface and is built wherever a guest thread's channel is; the
//! host's files where guest processes run now, on x86_64 and ARM64: in compartments on Windows, and
//! as the host processes themselves on Linux.

#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "kernel.mingw.rs"]
mod host;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "kernel.linux.rs"]
mod host;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "kernel.macos.rs"]
mod host;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub use host::*;

#[cfg(windows)]
use crate::child::Child;
use dsx_syscall::channel::Socket;
use dsx_syscall::{Channel, Reply, Request};
use std::io::Result;
#[cfg(not(windows))]
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard};

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// Ends the guest process `child`, which did what no host process of a guest does, and says so with
/// `why`: what it was asked, and what came. Its channels close then, as they do when it ends by
/// itself. This waits for nothing.
pub(crate) fn end(child: &Mutex<Child>, why: &str) {
    let mut child = locked(child);
    let number = child.id();
    // It fails, or does nothing, for a process that has ended.
    let _ = child.kill();
    eprintln!(
        "the host process {number} of a guest process did what it was not asked, and ends: {why}"
    );
}

/// Ends the guest process `child`, which the kernel is done with. The host returns from it once
/// every thread of the process is told to go, which is before it runs more of the process's code.
pub(crate) fn over(child: &Mutex<Child>) {
    // It fails, or does nothing, for a process that has ended.
    let _ = locked(child).kill();
}

/// A guest process's control channel: one thread of the process waits on it, apart from the
/// guest's threads. It starts a thread, applies the queued changes, or starts what answers
/// names, when the kernel's side asks. One caller at a time.
///
/// The process is asked here and not on a channel of one of its threads: those belong to
/// whoever runs that thread, and with more than one processor another one may be running it
/// right now. The control's thread says [`Request::Spawned`] whenever it waits.
///
/// A process that says something else there than it was asked is ended.
pub struct Control {
    channel: Mutex<Arc<Channel>>,
    child: Arc<Mutex<Child>>,
}

impl Control {
    /// The control on `channel` of the process `child`.
    pub fn new(channel: Arc<Channel>, child: Arc<Mutex<Child>>) -> Self {
        Self {
            channel: Mutex::new(channel),
            child,
        }
    }

    /// Whether the control's thread says `wanted`, once it says something.
    fn says(&self, control: &Channel, wanted: Request) -> bool {
        self.said(control.next(), wanted)
    }

    /// Whether `said`, what the control's thread said, is `wanted`.
    fn said(&self, said: Option<Request>, wanted: Request) -> bool {
        match said {
            Some(said) if said == wanted => true,
            Some(said) => {
                let (wanted, said) = (wanted.told(), said.told());
                end(
                    &self.child,
                    &format!("its control was to say {wanted}, and said {said}"),
                );
                false
            }
            None => false,
        }
    }

    /// Waits for the control's thread to say it waits, and gives it `reply`. `false` when the
    /// process is gone.
    pub fn ask(&self, reply: Reply) -> bool {
        let control = locked(&self.channel);
        if !self.says(&control, Request::Spawned) {
            return false;
        }
        control.reply(reply);
        true
    }

    /// As [`Control::ask`], and returns once the control says it did what `reply` asks.
    fn done(&self, reply: Reply) -> bool {
        let control = locked(&self.channel);
        if !self.says(&control, Request::Spawned) {
            return false;
        }
        control.reply(reply);
        if !self.says(&control, Request::Applied) {
            return false;
        }
        control.reply(Reply::Resume);
        true
    }

    /// [`Control::settle`] that calls `note` with where the control's thread is, each time a
    /// step of it waits longer than `long`.
    #[cfg(feature = "settle-dump")]
    pub fn settle_noting(&self, long: std::time::Duration, note: &dyn Fn(&str)) -> bool {
        let control = locked(&self.channel);
        let late = |step: &'static str| {
            let control = &control;
            move || {
                note(&format!(
                    "{step}; the control channel is {}",
                    control.stage()
                ))
            }
        };
        let waits = late("waiting for the control thread to wait");
        if !self.said(control.next_or_after(long, &waits), Request::Spawned) {
            return false;
        }
        control.reply(Reply::Apply);
        let applies = late("asked it to apply");
        if !self.said(control.next_or_after(long, &applies), Request::Applied) {
            return false;
        }
        control.reply(Reply::Resume);
        true
    }

    /// Has the process apply what is queued for it and returns when it did: the changes then
    /// hold for all its threads, also for those whose code runs, which go on running. `false`
    /// when the process is gone, and with it whatever its threads had.
    pub fn settle(&self) -> bool {
        self.done(Reply::Apply)
    }

    /// Has the process let go of the pages of the host's at `at`, of a thread that ended, and
    /// returns once its host thread is gone from them ([`Reply::Release`]). `false` when the
    /// process is gone, and with it the thread.
    pub fn release(&self, at: u64) -> bool {
        self.done(Reply::Release(at))
    }
}

/// Asks for a socket of the process's on `channel`, whose thread waits for the kernel's answer,
/// and returns the process's own handle of it, which it closes when it has its next reply. The
/// thread waits again then. `child`, the process, is ended when it answers anything else.
pub fn ask_socket(channel: &Channel, kind: Socket, child: &Mutex<Child>) -> Result<usize> {
    channel.reply(Reply::Socket(kind));
    match channel.next() {
        Some(Request::Socket(Ok(socket))) => Ok(socket),
        Some(Request::Socket(Err(error))) => Err(std::io::Error::from_raw_os_error(error)),
        said => {
            if let Some(said) = said {
                let said = said.told();
                end(
                    child,
                    &format!("a thread was asked for a socket, and said {said}"),
                );
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
}

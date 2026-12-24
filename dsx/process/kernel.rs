//! How the kernel's process starts a guest process and reaches it.
//!
//! What is the same on every host is here: the watch that closes the channels of a guest
//! process's threads when its host process ends ([`Watch`]), the process's control channel
//! ([`Control`]), and how a thread is asked for a socket ([`ask_socket`]). How a host starts the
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

#[cfg_attr(windows, path = "wait.mingw.rs")]
#[cfg_attr(unix, path = "wait.posix.rs")]
mod wait;

use dsx_syscall::channel::Socket;
use dsx_syscall::{Channel, Reply, Request};
use std::io::Result;
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// Ends the guest process `child`, which did what no host process of a guest does, and says so.
/// Its channels close then, as they do when it ends by itself. This waits for nothing.
pub(crate) fn end(child: &Mutex<Child>) {
    let mut child = locked(child);
    let number = child.id();
    // It fails, or does nothing, for a process that has ended.
    let _ = child.kill();
    eprintln!("the host process {number} of a guest process did what it was not asked, and ends");
}

/// The end of a guest process's host process, watched. When the process ends, for whatever
/// reason, every channel of its threads that the kernel's side still holds is closed: no
/// thread of the kernel that waits for a request of one of them waits for ever.
pub struct Watch {
    /// The channels of the process's threads, for as long as the kernel's side holds them.
    channels: Arc<Mutex<Vec<Weak<Channel>>>>,
    child: Arc<Mutex<Child>>,
    ended: Mutex<Receiver<Result<ExitStatus>>>,
}

impl Watch {
    /// Watches `child`, whose channels so far are `channels`, from a thread of its own.
    pub fn start(child: Child, channels: &[&Arc<Channel>]) -> Result<Self> {
        let channels = Arc::new(Mutex::new(
            (channels.iter())
                .map(|channel| Arc::downgrade(channel))
                .collect::<Vec<_>>(),
        ));
        let (send, ended) = mpsc::channel();
        let watched = channels.clone();
        let number = child.id();
        let running = wait::running(&child);
        let child = Arc::new(Mutex::new(child));
        let waited = child.clone();
        std::thread::Builder::new()
            .name("guest process watch".into())
            .spawn(move || {
                // Not locked while it runs: whoever ends it needs it then.
                wait::until_ended(running);
                let status = locked(&waited).wait();
                // The guest's process is killed with it, which is all that the guest's kernel can
                // say: what the host ended it for is said here.
                let code = status.as_ref().ok().and_then(ExitStatus::code);
                if let Some(why) = code.and_then(|code| crate::ended::by_the_host(code as u32)) {
                    eprintln!(
                        "the host process {number} of a guest process was ended by the host: {why}"
                    );
                }
                for channel in locked(&watched).iter() {
                    if let Some(channel) = channel.upgrade() {
                        channel.close();
                    }
                }
                let _ = send.send(status);
            })?;
        Ok(Self {
            channels,
            child,
            ended: Mutex::new(ended),
        })
    }

    /// The process that is watched.
    pub fn child(&self) -> &Arc<Mutex<Child>> {
        &self.child
    }

    /// Closes `channel` too when the process ends. Those the kernel's side let go of are
    /// forgotten here.
    pub fn add(&self, channel: &Arc<Channel>) {
        let mut channels = locked(&self.channels);
        channels.retain(|known| known.strong_count() > 0);
        channels.push(Arc::downgrade(channel));
    }

    /// Waits for the process to end and returns how it ended.
    pub fn wait(self) -> Result<ExitStatus> {
        self.ended
            .into_inner()
            .unwrap_or_else(|held| held.into_inner())
            .recv()
            .unwrap_or_else(|_| Err(std::io::Error::other("the watch of the process is gone")))
    }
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
        match control.next() {
            Some(said) if said == wanted => true,
            Some(_) => {
                end(&self.child);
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
            if said.is_some() {
                end(child);
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
}

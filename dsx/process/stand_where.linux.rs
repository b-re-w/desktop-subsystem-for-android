//! Where every thread of a guest stands, for a test whose guest does not go on: what both sides of each
//! channel are at, and what each host thread of the kernel's process and of the guest's processes waits in.
//!
//! Only a kernel's process that was started with [`ASKED`] in its environment keeps anything for this. It says it
//! once for each `SIGUSR2`, on a thread of its own: what hears everything else may be what stands still. It
//! waits for no lock.

use dsx_syscall::Channel;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock, TryLockError, Weak};

/// The environment variable that asks for it.
pub const ASKED: &str = "DSX_SAYS_WHERE_IT_STANDS";
/// How the last line begins.
pub const ENDS: &str = "stands: that is all";

/// Each channel, with the host's number of its process.
type Kept = Mutex<Vec<(u32, Weak<Channel>)>>;

static KEPT: OnceLock<Kept> = OnceLock::new();

/// Before any other thread is made: each keeps the signal blocked then, but the one that waits for it.
pub fn begin() {
    if std::env::var_os(ASKED).is_none() || KEPT.set(Kept::default()).is_err() {
        return;
    }
    // SAFETY: a zeroed set is a valid one, and only this thread's mask changes.
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR2);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let waits = std::thread::Builder::new().name("stands".into());
    let made = waits.spawn(move || loop {
        let mut signal = 0;
        // SAFETY: both are this frame's.
        if unsafe { libc::sigwait(&set, &mut signal) } == 0 {
            say();
        }
    });
    if let Err(why) = made {
        eprintln!("nobody says where the guest stands: {why}");
    }
}

/// Remembers `channel`, of the host process `process`, where it was asked for.
pub fn keep(process: u32, channel: &Arc<Channel>) {
    if let Some(kept) = KEPT.get() {
        let mut kept = kept.lock().unwrap_or_else(|held| held.into_inner());
        kept.retain(|(_, known)| known.strong_count() > 0);
        kept.push((process, Arc::downgrade(channel)));
    }
}

/// What the threads of the process `of` (or `self`) wait in, one to a line.
fn threads(of: &str) {
    let folder = format!("/proc/{of}/task");
    let Ok(entries) = std::fs::read_dir(&folder) else {
        eprintln!("stands: the process {of} is gone");
        return;
    };
    for entry in entries.flatten() {
        let says = |what: &str| {
            let said = std::fs::read_to_string(entry.path().join(what));
            said.map_or_else(|why| why.to_string(), |said| said.trim().to_owned())
        };
        eprintln!(
            "stands: process {of}, thread {} ({}): {} at {}",
            entry.file_name().to_string_lossy(),
            says("comm"),
            says("syscall"),
            says("wchan")
        );
    }
}

fn say() {
    let mut processes = BTreeSet::new();
    match KEPT.get().map(|kept| kept.try_lock()) {
        Some(Err(TryLockError::WouldBlock)) => eprintln!("stands: somebody holds the channels"),
        Some(kept) => {
            let kept = kept.unwrap_or_else(|held| match held {
                TryLockError::Poisoned(held) => held.into_inner(),
                TryLockError::WouldBlock => unreachable!("looked at above"),
            });
            for (process, channel) in kept.iter() {
                // This holds one of them for a moment: the last of it may go here, on a thread that hears nothing.
                if let Some(channel) = channel.upgrade() {
                    processes.insert(*process);
                    eprintln!("stands: a channel of process {process}: {}", channel.at());
                }
            }
        }
        None => {}
    }
    threads("self");
    for process in processes {
        threads(&process.to_string());
    }
    eprintln!("{ENDS}");
}
